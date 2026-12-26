//! Synthetic dataset seeding for isolated `--demo` vaults.
use kapi_model::{Event, EventKind, EventType, Source, UsageHour, UsageKind, Utc};
use kapi_store::ingest::Ingest;
use kapi_store::media_target::Target;
use kapi_store::reviews::{self, Kind as ReviewKind, UpsertInput, Visibility};
use kapi_store::views::ViewStore;
use kapi_store::Database;
use serde_json::{json, Map, Value};
use std::sync::Arc;

const DAY_MICROS: i64 = 86_400 * 1_000_000;
const HOUR_MICROS: i64 = 3_600 * 1_000_000;

fn at(now: Utc, delta_micros: i64) -> Utc {
    Utc::from_micros(now.micros().saturating_add(delta_micros)).unwrap_or(now)
}

fn floor_hour(ts: Utc) -> Utc {
    let micros = ts.micros();
    Utc::from_micros(micros - micros.rem_euclid(HOUR_MICROS)).unwrap_or(ts)
}

fn meta_map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn span_event(
    id: &str,
    event_type: EventType,
    source: Source,
    device_id: &str,
    title: &str,
    subtitle: &str,
    started_at: Utc,
    duration_s: i64,
    meta: Value,
) -> Event {
    Event {
        id: id.to_owned(),
        kind: EventKind::Span,
        event_type,
        source,
        device_id: device_id.to_owned(),
        dedup_key: format!("{source}:{id}"),
        title: title.to_owned(),
        subtitle: Some(subtitle.to_owned()),
        started_at,
        duration_s: Some(duration_s),
        meta: meta_map(meta),
    }
}

fn tmdb_target(kind: &str, ids: Vec<i64>) -> Target {
    Target {
        provider: "tmdb",
        kind: kind.into(),
        ids,
        artist: String::new(),
        title: String::new(),
        album: String::new(),
    }
}

fn igdb_target(title: &str) -> Target {
    Target {
        provider: "igdb",
        kind: "game".into(),
        ids: Vec::new(),
        artist: String::new(),
        title: kapi_model::normalize(title),
        album: String::new(),
    }
}

pub(crate) fn seed_demo_data(db: &Arc<Database>) -> Result<(), String> {
    let device_id = db
        .read(kapi_store::device::device_id_in)
        .map_err(|_| "Demo cihaz kimliği okunamadı.".to_owned())?;
    let now = Utc::now();
    let ingest = Ingest::new(Arc::clone(db));

    // Enable the built-in `public` view so `/reviews` and `/public/reviews` work immediately.
    ViewStore::new(db)
        .update(
            "public",
            "Public",
            &["listen", "watch", "read", "rating"],
            &["listening", "watching"],
            &[],
            Some(true),
            true,
        )
        .map_err(|_| "Demo public görünümü etkinleştirilemedi.".to_owned())?;

    let mut events = Vec::new();

    // ---- Listening: 6 synthetic tracks spread across the last 5 days ----
    for (id, source, title, artist, album, duration_s, offset) in [
        (
            "demo-track-1",
            Source::Lastfm,
            "Gece Yolculuğu",
            "Kuzey Işıkları",
            "Kış Kayıtları",
            248,
            -2 * HOUR_MICROS,
        ),
        (
            "demo-track-2",
            Source::Listenbrainz,
            "Mavi İstasyon",
            "Dalgakıran",
            "Liman Sesleri",
            215,
            -DAY_MICROS - 3 * HOUR_MICROS,
        ),
        (
            "demo-track-3",
            Source::Lastfm,
            "Cam Balkon",
            "Serin Akşam",
            "Yüksek Katlar",
            196,
            -2 * DAY_MICROS - 5 * HOUR_MICROS,
        ),
        (
            "demo-track-4",
            Source::Listenbrainz,
            "Taş Köprü",
            "Eski Nehir",
            "Kıyı Notları",
            274,
            -3 * DAY_MICROS - 4 * HOUR_MICROS,
        ),
        (
            "demo-track-5",
            Source::Lastfm,
            "İnce Yağmur",
            "Bozkır Synth",
            "Radyo 04",
            231,
            -4 * DAY_MICROS - 2 * HOUR_MICROS,
        ),
        (
            "demo-track-6",
            Source::Listenbrainz,
            "Sabah Tramvayı",
            "Bakır Tel",
            "İlk Sefer",
            204,
            -5 * DAY_MICROS - HOUR_MICROS,
        ),
    ] {
        events.push(span_event(
            id,
            EventType::Listen,
            source,
            &device_id,
            title,
            artist,
            at(now, offset),
            duration_s,
            json!({ "artist": artist, "album": album, "duration_s": duration_s }),
        ));
    }

    // ---- Watching: 2 TV episodes + 2 movies (`trakt`) with rich `media_cache` ----
    let show_tmdb_id: i64 = 900_101;
    let show_title = "Kutup İstasyonu";
    let movie_1_tmdb: i64 = 900_201;
    let movie_2_tmdb: i64 = 900_202;

    events.push(span_event(
        "demo-ep-1",
        EventType::Watch,
        Source::Trakt,
        &device_id,
        show_title,
        "S01E01",
        at(now, -20 * HOUR_MICROS),
        3120,
        json!({
            "type": "episode", "show": show_title, "show_tmdb_id": show_tmdb_id,
            "season": 1, "episode": 1, "episode_title": "Sıfırın Altında",
            "year": 2025, "genres": ["Bilim Kurgu", "Gizem"],
        }),
    ));
    events.push(span_event(
        "demo-ep-2",
        EventType::Watch,
        Source::Trakt,
        &device_id,
        show_title,
        "S01E02",
        at(now, -18 * HOUR_MICROS),
        2980,
        json!({
            "type": "episode", "show": show_title, "show_tmdb_id": show_tmdb_id,
            "season": 1, "episode": 2, "episode_title": "Buzul Altı Sinyali",
            "year": 2025, "genres": ["Bilim Kurgu", "Gizem"],
        }),
    ));
    events.push(span_event(
        "demo-movie-1",
        EventType::Watch,
        Source::Trakt,
        &device_id,
        "Sessiz Deniz",
        "2024",
        at(now, -2 * DAY_MICROS),
        7140,
        json!({ "type": "movie", "tmdb_id": movie_1_tmdb, "year": 2024, "genres": ["Dram", "Gerilim"] }),
    ));
    events.push(span_event(
        "demo-movie-2",
        EventType::Watch,
        Source::Trakt,
        &device_id,
        "Camdan Kent",
        "2023",
        at(now, -4 * DAY_MICROS),
        6480,
        json!({ "type": "movie", "tmdb_id": movie_2_tmdb, "year": 2023, "genres": ["Bilim Kurgu", "Macera"] }),
    ));

    // ---- Gaming: 4 synthetic game sessions across desktop/cloud sources ----
    let steam_appid: i64 = 990_001;
    for (id, source, title, subtitle, duration_s, offset, meta) in [
        (
            "demo-game-steam",
            Source::Steam,
            "Yıldız Haritacısı",
            "PC",
            5400,
            -DAY_MICROS - 2 * HOUR_MICROS,
            json!({ "platform": "PC", "appid": steam_appid, "year": 2024, "genres": ["Strateji", "Keşif"], "developer": "Bozkır Stüdyo" }),
        ),
        (
            "demo-game-heroic",
            Source::Heroic,
            "Bakır Kule",
            "PC (Heroic)",
            4200,
            -2 * DAY_MICROS - 8 * HOUR_MICROS,
            json!({ "platform": "PC (Heroic)", "app_name": "bakir-kule-demo", "year": 2023, "genres": ["RPG", "Bulmaca"], "developer": "Marmara Oyun" }),
        ),
        (
            "demo-game-lutris",
            Source::Lutris,
            "Rüzgar Değirmeni",
            "PC (Lutris)",
            3600,
            -3 * DAY_MICROS - 6 * HOUR_MICROS,
            json!({ "platform": "PC (Lutris)", "slug": "ruzgar-degirmeni-demo", "year": 2022, "genres": ["Platform", "Bağımsız"], "developer": "Ege Kolektif" }),
        ),
        (
            "demo-game-ra",
            Source::Retroachievements,
            "Neon Pist 94",
            "SNES",
            2700,
            -4 * DAY_MICROS - 7 * HOUR_MICROS,
            json!({ "platform": "SNES", "ra_game_id": 990_004, "year": 1994, "genres": ["Yarış", "Retro"], "developer": "Klasik Lab" }),
        ),
    ] {
        events.push(span_event(
            id,
            EventType::Game,
            source,
            &device_id,
            title,
            subtitle,
            at(now, offset),
            duration_s,
            meta,
        ));
    }

    // ---- Reading: 2 synthetic books (`hardcover`) ----
    for (id, title, author, duration_s, offset, meta) in [
        (
            "demo-book-1",
            "Zamanın Kenarında Notlar",
            "Aylin Demir",
            1800,
            -DAY_MICROS - 9 * HOUR_MICROS,
            json!({
                "author": "Aylin Demir", "hardcover_book_id": 880_001, "year": 2024,
                "genres": ["Deneme", "Bilim"], "status": "Okunuyor",
                "overview": "Gündelik zaman algısı, dijital arşivler ve kişisel hafıza üzerine kısa denemelerden oluşan yapay demo kitap.",
            }),
        ),
        (
            "demo-book-2",
            "Kuzey Deniz Feneri",
            "Kerem Yılmaz",
            2400,
            -3 * DAY_MICROS - 10 * HOUR_MICROS,
            json!({
                "author": "Kerem Yılmaz", "hardcover_book_id": 880_002, "year": 2021,
                "genres": ["Roman", "Gizem"], "status": "Tamamlandı",
                "overview": "Kış mevsiminde tek başına çalışan bir deniz feneri bekçisinin telsiz kayıtlarını konu alan yapay demo roman.",
            }),
        ),
    ] {
        events.push(span_event(
            id,
            EventType::Read,
            Source::Hardcover,
            &device_id,
            title,
            author,
            at(now, offset),
            duration_s,
            meta,
        ));
    }

    ingest
        .submit_events(&events)
        .map_err(|_| "Demo olayları eklenemedi.".to_owned())?;

    // ---- Rich `media_cache` entries (status: "ready") for Scrob-style detail modal ----
    let show_overview = "Kuzey Kutbu yakınlarındaki bir araştırma istasyonunda iletişim kesilince ekip, buzun altından gelen düzenli radyo sinyallerini çözmeye çalışır.";
    let cache_entries: Vec<(Target, Value, Utc)> = vec![
        (
            tmdb_target("show", vec![show_tmdb_id]),
            json!({
                "status": "ready", "provider": "tmdb", "attribution": "Yapay demo verisi",
                "overview": show_overview, "tagline": "Sessizliğin altında bir ritim var.",
                "release_year": 2025, "genres": ["Bilim Kurgu", "Gizem"],
                "seasons_count": 1, "episodes_count": 8,
            }),
            at(now, -18 * HOUR_MICROS),
        ),
        (
            tmdb_target("episode", vec![show_tmdb_id, 1, 1]),
            json!({
                "status": "ready", "provider": "tmdb", "attribution": "Yapay demo verisi",
                "episode_name": "Sıfırın Altında", "show_overview": show_overview,
                "overview": "Yeni vardiyanın istasyona gelişiyle birlikte hava sensörleri beklenmedik bir ısı anomalisi kaydeder.",
                "release_year": 2025, "genres": ["Bilim Kurgu", "Gizem"], "duration_s": 3120,
            }),
            at(now, -20 * HOUR_MICROS),
        ),
        (
            tmdb_target("episode", vec![show_tmdb_id, 1, 2]),
            json!({
                "status": "ready", "provider": "tmdb", "attribution": "Yapay demo verisi",
                "episode_name": "Buzul Altı Sinyali", "show_overview": show_overview,
                "overview": "Ekip eski bir sondaj haritası bularak sinyalin kaynağını buz tabakasının yüz metre altında tespit eder.",
                "release_year": 2025, "genres": ["Bilim Kurgu", "Gizem"], "duration_s": 2980,
            }),
            at(now, -18 * HOUR_MICROS),
        ),
        (
            tmdb_target("movie", vec![movie_1_tmdb]),
            json!({
                "status": "ready", "provider": "tmdb", "attribution": "Yapay demo verisi",
                "overview": "Kıyı kasabasında geçen ağır tempolu bir dram: eski bir kaptan, kaybolan seyir defterinin peşinden açık denize döner.",
                "tagline": "Her dalga bir iz bırakır.", "release_year": 2024,
                "genres": ["Dram", "Gerilim"], "duration_s": 7140,
            }),
            at(now, -2 * DAY_MICROS),
        ),
        (
            tmdb_target("movie", vec![movie_2_tmdb]),
            json!({
                "status": "ready", "provider": "tmdb", "attribution": "Yapay demo verisi",
                "overview": "Tamamen cam kubbelerle örtülü bir şehirde bir mimar, güneş ışığının neden yılda bir gün kesildiğini araştırır.",
                "tagline": "Işığı saklayan duvarlar yoktur.", "release_year": 2023,
                "genres": ["Bilim Kurgu", "Macera"], "duration_s": 6480,
            }),
            at(now, -4 * DAY_MICROS),
        ),
        (
            igdb_target("Yıldız Haritacısı"),
            json!({
                "status": "ready", "provider": "igdb", "attribution": "Yapay demo verisi",
                "overview": "Rota planlama ve kaynak yönetimine odaklanan, sakin tempolu bir uzay keşif strateji oyunu.",
                "release_year": 2024, "genres": ["Strateji", "Keşif"], "developer": "Bozkır Stüdyo",
            }),
            at(now, -DAY_MICROS - 2 * HOUR_MICROS),
        ),
        (
            igdb_target("Bakır Kule"),
            json!({
                "status": "ready", "provider": "igdb", "attribution": "Yapay demo verisi",
                "overview": "Saat mekanizmalarıyla dolu çok katlı bir kulede geçen izometrik bulmaca ve rol yapma oyunu.",
                "release_year": 2023, "genres": ["RPG", "Bulmaca"], "developer": "Marmara Oyun",
            }),
            at(now, -2 * DAY_MICROS - 8 * HOUR_MICROS),
        ),
        (
            igdb_target("Rüzgar Değirmeni"),
            json!({
                "status": "ready", "provider": "igdb", "attribution": "Yapay demo verisi",
                "overview": "Yel değirmenleri ve taş yollarla örülü tepelerde geçen el çizimi bir platform macerası.",
                "release_year": 2022, "genres": ["Platform", "Bağımsız"], "developer": "Ege Kolektif",
            }),
            at(now, -3 * DAY_MICROS - 6 * HOUR_MICROS),
        ),
        (
            igdb_target("Neon Pist 94"),
            json!({
                "status": "ready", "provider": "igdb", "attribution": "Yapay demo verisi",
                "overview": "16-bit estetiğinde, gece yağmurunda geçen hızlı refleks odaklı klasik arcade yarış oyunu.",
                "release_year": 1994, "genres": ["Yarış", "Retro"], "developer": "Klasik Lab",
            }),
            at(now, -4 * DAY_MICROS - 7 * HOUR_MICROS),
        ),
    ];
    for (target, metadata, event_at) in cache_entries {
        kapi_store::media::put(db, &target.key(), &metadata, None, 0.0, event_at)
            .map_err(|_| "Demo medya önbelleği yazılamadı.".to_owned())?;
    }

    // ---- Usage hours: last 3 days of synthetic apps and domains (`activitywatch`) ----
    let base_hour = floor_hour(now);
    let mut usage_rows = Vec::new();
    for day in 0..3_i64 {
        let h_apps = at(base_hour, -(day * DAY_MICROS + 2 * HOUR_MICROS));
        let h_domains = at(base_hour, -(day * DAY_MICROS + 3 * HOUR_MICROS));
        for (hour, kind, name, seconds) in [
            (h_apps, UsageKind::App, "Kod Editörü", 2400 - day * 300),
            (h_apps, UsageKind::App, "Tarayıcı", 1200),
            (
                h_domains,
                UsageKind::Domain,
                "docs.example.test",
                1800 - day * 200,
            ),
            (h_domains, UsageKind::Domain, "git.example.test", 900),
        ] {
            usage_rows.push(UsageHour {
                hour,
                kind,
                name: name.to_owned(),
                seconds,
                device_id: device_id.clone(),
                source: Source::Activitywatch,
            });
        }
    }
    ingest
        .upsert_usage(&usage_rows)
        .map_err(|_| "Demo ekran kullanımı eklenemedi.".to_owned())?;

    // ---- Reviews: 4 synthetic reviews (show, movie, game, book) ----
    let now_ts = now.timestamp();
    let review_inputs = [
        UpsertInput {
            kind: ReviewKind::Show,
            item_key: format!("tmdb:{show_tmdb_id}"),
            title: show_title.to_owned(),
            rating: Some(9),
            body: "İlk iki bölüm atmosferi çok güçlü kuruyor; ses tasarımı ve yavaş gerilim dengesi harika."
                .to_owned(),
            spoiler: false,
            visibility: Visibility::Public,
        },
        UpsertInput {
            kind: ReviewKind::Movie,
            item_key: format!("tmdb:{movie_1_tmdb}"),
            title: "Sessiz Deniz".to_owned(),
            rating: Some(8),
            body: "Finaldeki seyir defteri sahnesi tüm yolculuğun anlamını tersine çeviriyor."
                .to_owned(),
            spoiler: true,
            visibility: Visibility::Public,
        },
        UpsertInput {
            kind: ReviewKind::Game,
            item_key: format!("steam:{steam_appid}"),
            title: "Yıldız Haritacısı".to_owned(),
            rating: Some(7),
            body: "Akşamları kafa dinlemek için ideal ama ileri sektörlerde tempo biraz düşüyor."
                .to_owned(),
            spoiler: false,
            visibility: Visibility::Private,
        },
        UpsertInput {
            kind: ReviewKind::Book,
            item_key: "hc:880001".to_owned(),
            title: "Zamanın Kenarında Notlar".to_owned(),
            rating: Some(9),
            body: "Dijital hafıza ve gündelik zaman algısı üzerine sakin ama düşündürücü denemeler."
                .to_owned(),
            spoiler: false,
            visibility: Visibility::Public,
        },
    ];
    db.transaction(|c| {
        for input in &review_inputs {
            reviews::upsert(c, input, &now_ts)?;
        }
        Ok(())
    })
    .map_err(|_| "Demo incelemeleri eklenemedi.".to_owned())?;

    Ok(())
}
