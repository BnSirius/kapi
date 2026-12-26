//! Isolated, synthetic demo mode for `kapi serve --demo`.
//!
//! Creates or reopens a dedicated demo vault marked by `.kapi-demo`, using a fixed synthetic
//! passphrase without touching the system keyring, real user directories, local collectors, or
//! the network. Refuses fail-closed if the target directory holds any files without `.kapi-demo`.
use kapi_model::{Event, EventKind, EventType, Source, UsageHour, UsageKind, Utc};
use kapi_store::ingest::Ingest;
use kapi_store::media_target::Target;
use kapi_store::reviews::{self, Kind as ReviewKind, UpsertInput, Visibility};
use kapi_store::views::ViewStore;
use kapi_store::{Database, KdfParams, Vault, KEYFILE_NAME};
use serde_json::{json, Map, Value};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

pub const DEMO_MARKER_NAME: &str = ".kapi-demo";
pub const DEMO_MARKER_CONTENT: &str = "kapi-demo-v1\n";
pub const DEMO_PASSPHRASE: &str = "kapi-demo-passphrase";
pub const EXISTING_VAULT_ERROR: &str =
    "Demo modu mevcut kasa dizinini değiştiremez; boş bir --data-dir ver.";

const DAY_MICROS: i64 = 86_400 * 1_000_000;
const HOUR_MICROS: i64 = 3_600 * 1_000_000;

/// Verifies that `data_dir` is a real (non-symlink) directory carrying a real (non-symlink)
/// `.kapi-demo` marker whose content matches [`DEMO_MARKER_CONTENT`].
pub fn verify_demo_dir(data_dir: &Path) -> Result<(), String> {
    let dir_meta = fs::symlink_metadata(data_dir).map_err(|_| EXISTING_VAULT_ERROR.to_owned())?;
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return Err(EXISTING_VAULT_ERROR.to_owned());
    }
    let marker_path = data_dir.join(DEMO_MARKER_NAME);
    let marker_meta =
        fs::symlink_metadata(&marker_path).map_err(|_| EXISTING_VAULT_ERROR.to_owned())?;
    if marker_meta.file_type().is_symlink() || !marker_meta.is_file() {
        return Err(EXISTING_VAULT_ERROR.to_owned());
    }
    let content = fs::read_to_string(&marker_path).map_err(|_| EXISTING_VAULT_ERROR.to_owned())?;
    if content != DEMO_MARKER_CONTENT {
        return Err(EXISTING_VAULT_ERROR.to_owned());
    }
    Ok(())
}

/// Ensures an isolated `0o700` runtime directory inside `data_dir` so demo servers never write
/// to the user's real `$XDG_RUNTIME_DIR/kapi/server-<port>.key`.
pub fn ensure_demo_runtime_dir(data_dir: &Path) -> Result<std::path::PathBuf, String> {
    let runtime_dir = data_dir.join(".runtime");
    match fs::symlink_metadata(&runtime_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err("Demo çalışma dizini geçersiz.".to_owned());
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(&runtime_dir)
                .map_err(|_| "Demo çalışma dizini oluşturulamadı.".to_owned())?;
        }
        Err(_) => return Err("Demo çalışma dizini okunamadı.".to_owned()),
    }
    set_dir_mode(&runtime_dir);
    Ok(runtime_dir)
}

/// Guards `data_dir`, creates (and seeds) a fresh synthetic demo vault if absent, or unlocks
/// an existing `.kapi-demo` vault with [`DEMO_PASSPHRASE`].
pub fn prepare_demo_vault(data_dir: &Path, kdf: KdfParams) -> Result<Arc<Vault>, String> {
    let marker_path = data_dir.join(DEMO_MARKER_NAME);
    let has_valid_marker = match fs::symlink_metadata(data_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(EXISTING_VAULT_ERROR.to_owned());
            }
            match fs::symlink_metadata(&marker_path) {
                Ok(marker_meta) => {
                    if marker_meta.file_type().is_symlink() || !marker_meta.is_file() {
                        return Err(EXISTING_VAULT_ERROR.to_owned());
                    }
                    let content = fs::read_to_string(&marker_path)
                        .map_err(|_| EXISTING_VAULT_ERROR.to_owned())?;
                    if content != DEMO_MARKER_CONTENT {
                        return Err(EXISTING_VAULT_ERROR.to_owned());
                    }
                    true
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    let mut entries = fs::read_dir(data_dir)
                        .map_err(|_| "Demo dizini okunamadı; boş bir --data-dir ver.".to_owned())?;
                    if entries.next().is_some() {
                        return Err(EXISTING_VAULT_ERROR.to_owned());
                    }
                    set_dir_mode(data_dir);
                    false
                }
                Err(_) => return Err(EXISTING_VAULT_ERROR.to_owned()),
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(data_dir).map_err(|_| {
                "Demo dizini oluşturulamadı; yolu ve izinleri kontrol et.".to_owned()
            })?;
            set_dir_mode(data_dir);
            false
        }
        Err(_) => return Err(EXISTING_VAULT_ERROR.to_owned()),
    };

    let keyfile_exists = data_dir.join(KEYFILE_NAME).is_file();
    if keyfile_exists {
        if !has_valid_marker {
            return Err(EXISTING_VAULT_ERROR.to_owned());
        }
        let vault = Vault::open(data_dir)
            .map_err(|_| "Demo kasası açılamadı; dizini kontrol et.".to_owned())?;
        vault
            .unlock(DEMO_PASSPHRASE)
            .map_err(|_| "Demo kasasının kilidi açılamadı; boş bir --data-dir ver.".to_owned())?;
        let db = Database::open(Arc::clone(&vault), data_dir.join("kapi.db"))
            .map_err(|_| "Demo veritabanı açılamadı.".to_owned())?;
        drop(db);
        return Ok(vault);
    }

    if data_dir.join("kapi.db").exists() {
        return Err(EXISTING_VAULT_ERROR.to_owned());
    }

    let (vault, _recovery) = Vault::create(data_dir, DEMO_PASSPHRASE, kdf)
        .map_err(|_| "Demo kasası oluşturulamadı.".to_owned())?;
    let db = Arc::new(
        Database::open(Arc::clone(&vault), data_dir.join("kapi.db"))
            .map_err(|_| "Demo veritabanı oluşturulamadı.".to_owned())?,
    );
    seed_demo_data(&db)?;
    if !has_valid_marker {
        write_marker(&marker_path)?;
    }
    Ok(vault)
}

#[cfg(unix)]
fn set_dir_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn set_dir_mode(_path: &Path) {}

fn write_marker(path: &Path) -> Result<(), String> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(path)
        .map_err(|_| "Demo işaret dosyası yazılamadı.".to_owned())?;
    file.write_all(DEMO_MARKER_CONTENT.as_bytes())
        .map_err(|_| "Demo işaret dosyası yazılamadı.".to_owned())?;
    Ok(())
}

fn at(now: Utc, delta_micros: i64) -> Utc {
    Utc::from_micros(now.micros().saturating_add(delta_micros)).unwrap_or(now)
}

fn floor_hour(ts: Utc) -> Utc {
    let micros = ts.micros();
    let floored = micros - micros.rem_euclid(HOUR_MICROS);
    Utc::from_micros(floored).unwrap_or(ts)
}

fn meta_map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn seed_demo_data(db: &Arc<Database>) -> Result<(), String> {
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
    let tracks = [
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
    ];
    for (id, source, title, artist, album, duration_s, offset) in tracks {
        events.push(Event {
            id: id.to_owned(),
            kind: EventKind::Span,
            event_type: EventType::Listen,
            source,
            device_id: device_id.clone(),
            dedup_key: format!("{source}:{id}"),
            title: title.to_owned(),
            subtitle: Some(artist.to_owned()),
            started_at: at(now, offset),
            duration_s: Some(duration_s),
            meta: meta_map(json!({
                "artist": artist,
                "album": album,
                "duration_s": duration_s,
            })),
        });
    }

    // ---- Watching: 2 TV episodes + 2 movies (`trakt`) with rich `media_cache` ----
    let show_tmdb_id: i64 = 900_101;
    let show_title = "Kutup İstasyonu";
    let movie_1_tmdb: i64 = 900_201;
    let movie_2_tmdb: i64 = 900_202;

    events.push(Event {
        id: "demo-ep-1".to_owned(),
        kind: EventKind::Span,
        event_type: EventType::Watch,
        source: Source::Trakt,
        device_id: device_id.clone(),
        dedup_key: "trakt:demo-ep-1".to_owned(),
        title: show_title.to_owned(),
        subtitle: Some("S01E01".to_owned()),
        started_at: at(now, -20 * HOUR_MICROS),
        duration_s: Some(3120),
        meta: meta_map(json!({
            "type": "episode",
            "show": show_title,
            "show_tmdb_id": show_tmdb_id,
            "season": 1,
            "episode": 1,
            "episode_title": "Sıfırın Altında",
            "year": 2025,
            "genres": ["Bilim Kurgu", "Gizem"],
        })),
    });
    events.push(Event {
        id: "demo-ep-2".to_owned(),
        kind: EventKind::Span,
        event_type: EventType::Watch,
        source: Source::Trakt,
        device_id: device_id.clone(),
        dedup_key: "trakt:demo-ep-2".to_owned(),
        title: show_title.to_owned(),
        subtitle: Some("S01E02".to_owned()),
        started_at: at(now, -18 * HOUR_MICROS),
        duration_s: Some(2980),
        meta: meta_map(json!({
            "type": "episode",
            "show": show_title,
            "show_tmdb_id": show_tmdb_id,
            "season": 1,
            "episode": 2,
            "episode_title": "Buzul Altı Sinyali",
            "year": 2025,
            "genres": ["Bilim Kurgu", "Gizem"],
        })),
    });
    events.push(Event {
        id: "demo-movie-1".to_owned(),
        kind: EventKind::Span,
        event_type: EventType::Watch,
        source: Source::Trakt,
        device_id: device_id.clone(),
        dedup_key: "trakt:demo-movie-1".to_owned(),
        title: "Sessiz Deniz".to_owned(),
        subtitle: Some("2024".to_owned()),
        started_at: at(now, -2 * DAY_MICROS),
        duration_s: Some(7140),
        meta: meta_map(json!({
            "type": "movie",
            "tmdb_id": movie_1_tmdb,
            "year": 2024,
            "genres": ["Dram", "Gerilim"],
        })),
    });
    events.push(Event {
        id: "demo-movie-2".to_owned(),
        kind: EventKind::Span,
        event_type: EventType::Watch,
        source: Source::Trakt,
        device_id: device_id.clone(),
        dedup_key: "trakt:demo-movie-2".to_owned(),
        title: "Camdan Kent".to_owned(),
        subtitle: Some("2023".to_owned()),
        started_at: at(now, -4 * DAY_MICROS),
        duration_s: Some(6480),
        meta: meta_map(json!({
            "type": "movie",
            "tmdb_id": movie_2_tmdb,
            "year": 2023,
            "genres": ["Bilim Kurgu", "Macera"],
        })),
    });

    // ---- Gaming: 4 synthetic game sessions across desktop/cloud sources ----
    let steam_appid: i64 = 990_001;
    let games = [
        (
            "demo-game-steam",
            Source::Steam,
            "Yıldız Haritacısı",
            "PC",
            5400,
            -DAY_MICROS - 2 * HOUR_MICROS,
            json!({
                "platform": "PC",
                "appid": steam_appid,
                "year": 2024,
                "genres": ["Strateji", "Keşif"],
                "developer": "Bozkır Stüdyo",
            }),
        ),
        (
            "demo-game-heroic",
            Source::Heroic,
            "Bakır Kule",
            "PC (Heroic)",
            4200,
            -2 * DAY_MICROS - 8 * HOUR_MICROS,
            json!({
                "platform": "PC (Heroic)",
                "app_name": "bakir-kule-demo",
                "year": 2023,
                "genres": ["RPG", "Bulmaca"],
                "developer": "Marmara Oyun",
            }),
        ),
        (
            "demo-game-lutris",
            Source::Lutris,
            "Rüzgar Değirmeni",
            "PC (Lutris)",
            3600,
            -3 * DAY_MICROS - 6 * HOUR_MICROS,
            json!({
                "platform": "PC (Lutris)",
                "slug": "ruzgar-degirmeni-demo",
                "year": 2022,
                "genres": ["Platform", "Bağımsız"],
                "developer": "Ege Kolektif",
            }),
        ),
        (
            "demo-game-ra",
            Source::Retroachievements,
            "Neon Pist 94",
            "SNES",
            2700,
            -4 * DAY_MICROS - 7 * HOUR_MICROS,
            json!({
                "platform": "SNES",
                "ra_game_id": 990_004,
                "year": 1994,
                "genres": ["Yarış", "Retro"],
                "developer": "Klasik Lab",
            }),
        ),
    ];
    for (id, source, title, subtitle, duration_s, offset, meta) in games {
        events.push(Event {
            id: id.to_owned(),
            kind: EventKind::Span,
            event_type: EventType::Game,
            source,
            device_id: device_id.clone(),
            dedup_key: format!("{source}:{id}"),
            title: title.to_owned(),
            subtitle: Some(subtitle.to_owned()),
            started_at: at(now, offset),
            duration_s: Some(duration_s),
            meta: meta_map(meta),
        });
    }

    // ---- Reading: 2 synthetic books (`hardcover`) ----
    let books = [
        (
            "demo-book-1",
            "Zamanın Kenarında Notlar",
            "Aylin Demir",
            1800,
            -DAY_MICROS - 9 * HOUR_MICROS,
            json!({
                "author": "Aylin Demir",
                "hardcover_book_id": 880_001,
                "year": 2024,
                "genres": ["Deneme", "Bilim"],
                "overview": "Gündelik zaman algısı, dijital arşivler ve kişisel hafıza üzerine kısa denemelerden oluşan yapay demo kitap.",
                "status": "Okunuyor",
            }),
        ),
        (
            "demo-book-2",
            "Kuzey Deniz Feneri",
            "Kerem Yılmaz",
            2400,
            -3 * DAY_MICROS - 10 * HOUR_MICROS,
            json!({
                "author": "Kerem Yılmaz",
                "hardcover_book_id": 880_002,
                "year": 2021,
                "genres": ["Roman", "Gizem"],
                "overview": "Kış mevsiminde tek başına çalışan bir deniz feneri bekçisinin telsiz kayıtlarını konu alan yapay demo roman.",
                "status": "Tamamlandı",
            }),
        ),
    ];
    for (id, title, author, duration_s, offset, meta) in books {
        events.push(Event {
            id: id.to_owned(),
            kind: EventKind::Span,
            event_type: EventType::Read,
            source: Source::Hardcover,
            device_id: device_id.clone(),
            dedup_key: format!("hardcover:{id}"),
            title: title.to_owned(),
            subtitle: Some(author.to_owned()),
            started_at: at(now, offset),
            duration_s: Some(duration_s),
            meta: meta_map(meta),
        });
    }

    ingest
        .submit_events(&events)
        .map_err(|_| "Demo olayları eklenemedi.".to_owned())?;

    // ---- Rich `media_cache` entries (status: "ready") for Scrob-style detail modal ----
    let show_cache = json!({
        "status": "ready",
        "provider": "tmdb",
        "attribution": "Yapay demo verisi",
        "overview": "Kuzey Kutbu yakınlarındaki bir araştırma istasyonunda iletişim kesilince ekip, buzun altından gelen düzenli radyo sinyallerini çözmeye çalışır.",
        "tagline": "Sessizliğin altında bir ritim var.",
        "release_year": 2025,
        "genres": ["Bilim Kurgu", "Gizem"],
        "seasons_count": 1,
        "episodes_count": 8,
    });
    let cache_entries: Vec<(Target, Value, Utc)> = vec![
        (
            Target {
                provider: "tmdb",
                kind: "show".into(),
                ids: vec![show_tmdb_id],
                artist: String::new(),
                title: String::new(),
                album: String::new(),
            },
            show_cache,
            at(now, -18 * HOUR_MICROS),
        ),
        (
            Target {
                provider: "tmdb",
                kind: "episode".into(),
                ids: vec![show_tmdb_id, 1, 1],
                artist: String::new(),
                title: String::new(),
                album: String::new(),
            },
            json!({
                "status": "ready",
                "provider": "tmdb",
                "attribution": "Yapay demo verisi",
                "episode_name": "Sıfırın Altında",
                "overview": "Yeni vardiyanın istasyona gelişiyle birlikte hava sensörleri beklenmedik bir ısı anomalisi kaydeder.",
                "show_overview": "Kuzey Kutbu yakınlarındaki bir araştırma istasyonunda iletişim kesilince ekip, buzun altından gelen düzenli radyo sinyallerini çözmeye çalışır.",
                "release_year": 2025,
                "genres": ["Bilim Kurgu", "Gizem"],
                "duration_s": 3120,
            }),
            at(now, -20 * HOUR_MICROS),
        ),
        (
            Target {
                provider: "tmdb",
                kind: "episode".into(),
                ids: vec![show_tmdb_id, 1, 2],
                artist: String::new(),
                title: String::new(),
                album: String::new(),
            },
            json!({
                "status": "ready",
                "provider": "tmdb",
                "attribution": "Yapay demo verisi",
                "episode_name": "Buzul Altı Sinyali",
                "overview": "Ekip eski bir sondaj haritası bularak sinyalin kaynağını buz tabakasının yüz metre altında tespit eder.",
                "show_overview": "Kuzey Kutbu yakınlarındaki bir araştırma istasyonunda iletişim kesilince ekip, buzun altından gelen düzenli radyo sinyallerini çözmeye çalışır.",
                "release_year": 2025,
                "genres": ["Bilim Kurgu", "Gizem"],
                "duration_s": 2980,
            }),
            at(now, -18 * HOUR_MICROS),
        ),
        (
            Target {
                provider: "tmdb",
                kind: "movie".into(),
                ids: vec![movie_1_tmdb],
                artist: String::new(),
                title: String::new(),
                album: String::new(),
            },
            json!({
                "status": "ready",
                "provider": "tmdb",
                "attribution": "Yapay demo verisi",
                "overview": "Kıyı kasabasında geçen ağır tempolu bir dram: eski bir kaptan, kaybolan seyir defterinin peşinden açık denize döner.",
                "tagline": "Her dalga bir iz bırakır.",
                "release_year": 2024,
                "genres": ["Dram", "Gerilim"],
                "duration_s": 7140,
            }),
            at(now, -2 * DAY_MICROS),
        ),
        (
            Target {
                provider: "tmdb",
                kind: "movie".into(),
                ids: vec![movie_2_tmdb],
                artist: String::new(),
                title: String::new(),
                album: String::new(),
            },
            json!({
                "status": "ready",
                "provider": "tmdb",
                "attribution": "Yapay demo verisi",
                "overview": "Tamamen cam kubbelerle örtülü bir şehirde bir mimar, güneş ışığının neden yılda bir gün kesildiğini araştırır.",
                "tagline": "Işığı saklayan duvarlar yoktur.",
                "release_year": 2023,
                "genres": ["Bilim Kurgu", "Macera"],
                "duration_s": 6480,
            }),
            at(now, -4 * DAY_MICROS),
        ),
        (
            Target {
                provider: "igdb",
                kind: "game".into(),
                ids: Vec::new(),
                artist: String::new(),
                title: kapi_model::normalize("Yıldız Haritacısı"),
                album: String::new(),
            },
            json!({
                "status": "ready",
                "provider": "igdb",
                "attribution": "Yapay demo verisi",
                "overview": "Rota planlama ve kaynak yönetimine odaklanan, sakin tempolu bir uzay keşif strateji oyunu.",
                "release_year": 2024,
                "genres": ["Strateji", "Keşif"],
                "developer": "Bozkır Stüdyo",
            }),
            at(now, -DAY_MICROS - 2 * HOUR_MICROS),
        ),
        (
            Target {
                provider: "igdb",
                kind: "game".into(),
                ids: Vec::new(),
                artist: String::new(),
                title: kapi_model::normalize("Bakır Kule"),
                album: String::new(),
            },
            json!({
                "status": "ready",
                "provider": "igdb",
                "attribution": "Yapay demo verisi",
                "overview": "Saat mekanizmalarıyla dolu çok katlı bir kulede geçen izometrik bulmaca ve rol yapma oyunu.",
                "release_year": 2023,
                "genres": ["RPG", "Bulmaca"],
                "developer": "Marmara Oyun",
            }),
            at(now, -2 * DAY_MICROS - 8 * HOUR_MICROS),
        ),
        (
            Target {
                provider: "igdb",
                kind: "game".into(),
                ids: Vec::new(),
                artist: String::new(),
                title: kapi_model::normalize("Rüzgar Değirmeni"),
                album: String::new(),
            },
            json!({
                "status": "ready",
                "provider": "igdb",
                "attribution": "Yapay demo verisi",
                "overview": "Yel değirmenleri ve taş yollarla örülü tepelerde geçen el çizimi bir platform macerası.",
                "release_year": 2022,
                "genres": ["Platform", "Bağımsız"],
                "developer": "Ege Kolektif",
            }),
            at(now, -3 * DAY_MICROS - 6 * HOUR_MICROS),
        ),
        (
            Target {
                provider: "igdb",
                kind: "game".into(),
                ids: Vec::new(),
                artist: String::new(),
                title: kapi_model::normalize("Neon Pist 94"),
                album: String::new(),
            },
            json!({
                "status": "ready",
                "provider": "igdb",
                "attribution": "Yapay demo verisi",
                "overview": "16-bit estetiğinde, gece yağmurunda geçen hızlı refleks odaklı klasik arcade yarış oyunu.",
                "release_year": 1994,
                "genres": ["Yarış", "Retro"],
                "developer": "Klasik Lab",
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
        usage_rows.push(UsageHour {
            hour: h_apps,
            kind: UsageKind::App,
            name: "Kod Editörü".to_owned(),
            seconds: 2400 - day * 300,
            device_id: device_id.clone(),
            source: Source::Activitywatch,
        });
        usage_rows.push(UsageHour {
            hour: h_apps,
            kind: UsageKind::App,
            name: "Tarayıcı".to_owned(),
            seconds: 1200,
            device_id: device_id.clone(),
            source: Source::Activitywatch,
        });
        usage_rows.push(UsageHour {
            hour: h_domains,
            kind: UsageKind::Domain,
            name: "docs.example.test".to_owned(),
            seconds: 1800 - day * 200,
            device_id: device_id.clone(),
            source: Source::Activitywatch,
        });
        usage_rows.push(UsageHour {
            hour: h_domains,
            kind: UsageKind::Domain,
            name: "git.example.test".to_owned(),
            seconds: 900,
            device_id: device_id.clone(),
            source: Source::Activitywatch,
        });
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
