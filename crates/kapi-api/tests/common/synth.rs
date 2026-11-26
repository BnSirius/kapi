//! Rust port of `scripts/golden/synth.py` (SplitMix64 synthetic years). Bit-for-bit normative:
//! `r6-large-year-generator` pins the result through the summary hash. Everything is invented;
//! nothing here reads a real source.
#![allow(dead_code)]
use kapi_model::Utc;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub const DEVICE: &str = "00000000-0000-4000-8000-000000000001";
const ARTISTS: [&str; 12] = [
    "Örnek Grup",
    "İNCİ Trio",
    "ıslak Rüzgâr",
    "Çınar & Şahin",
    "Ğ Kolektifi",
    "Kuzey Işıkları",
    "Mavi Öğle",
    "Ünlü Yazar",
    "Zeytin Dalı",
    "Aşk-ı Memnu Ensemble",
    "Dolunay",
    "Peri Bacası",
];
const SHOWS: [&str; 4] = ["Dizi Bir", "Dizi İki", "ŞEHİR Hikâyeleri", "Gece Yarısı"];
const GAMES: [&str; 5] = ["Oyun A", "Oyun B", "İlk Oyun", "Çizgi Dünya", "Ötesi"];
const BOOKS: [&str; 4] = [
    "Kurgusal Kitap",
    "İkinci Kitap",
    "Işıklı Sokak",
    "Üçüncü Roman",
];
const APPS: [&str; 5] = ["Editör", "Tarayıcı", "Terminal", "ÖRNEK UYGULAMA", "Notlar"];
const DOMAINS: [&str; 4] = [
    "example.invalid",
    "ders.example.com.tr",
    "music.example.test",
    "docs.example.test",
];

pub struct SplitMix64(u64);

impl SplitMix64 {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

#[derive(Clone, Copy)]
pub struct Params {
    pub seed: u64,
    pub year: i64,
    pub events: usize,
    pub usage: usize,
}

impl Params {
    /// `{"tohum","yil","olay_sayisi","kullanim_sayisi"}` of a golden case.
    pub fn from_value(value: &Value) -> Self {
        Self {
            seed: value["tohum"].as_u64().unwrap(),
            year: value["yil"].as_i64().unwrap(),
            events: value["olay_sayisi"].as_u64().unwrap() as usize,
            usage: value["kullanim_sayisi"].as_u64().unwrap() as usize,
        }
    }
}

fn year_start(year: i64) -> Utc {
    Utc::from_civil(year, 1, 1, 0, 0, 0, 0).unwrap()
}

fn seconds_in_year(year: i64) -> i64 {
    year_start(year + 1).micros_since(year_start(year)) / 1_000_000
}

pub fn synth_events(params: Params) -> Vec<Value> {
    let mut rng = SplitMix64::new(params.seed);
    let (start, total) = (year_start(params.year), seconds_in_year(params.year));
    let mut events = Vec::with_capacity(params.events);
    for index in 0..params.events {
        let [roll, second, length, artist, title, extra] = [(); 6].map(|()| rng.next());
        let at = start
            .checked_add_seconds((second % (total as u64 - 86_400)) as i64)
            .unwrap()
            .json();
        let identity = format!("{}:s{}:{index}", params.year, params.seed);
        let mut event = json!({
            "id": format!("s{}-{index:06}", params.seed),
            "device_id": DEVICE,
            "started_at": at,
        });
        let pick = roll % 100;
        let extra_fields = if pick < 55 {
            let name = ARTISTS[(artist % 12) as usize];
            json!({
                "kind": "span", "type": "listen", "source": "lastfm",
                "dedup_key": format!("lastfm:{identity}"),
                "title": format!("Parça {}", title % 150), "subtitle": name,
                "duration_s": 30 + length % 300,
                "meta": {"artist": name, "album": format!("Albüm {}", extra % 20)},
            })
        } else if pick < 70 {
            let show = SHOWS[(artist % 4) as usize];
            json!({
                "kind": "span", "type": "watch", "source": "trakt",
                "dedup_key": format!("trakt:{identity}"),
                "title": format!("Bölüm {}", title % 40), "subtitle": show,
                "duration_s": 600 + length % 6000,
                "meta": {"show": show, "season": 1 + extra % 4},
            })
        } else if pick < 85 {
            let game = GAMES[(artist % 5) as usize];
            json!({
                "kind": "span", "type": "game", "source": "steam",
                "dedup_key": format!("steam:{identity}"),
                "title": game, "duration_s": 60 + length % 7200,
                "meta": {"estimated": extra % 3 == 0},
            })
        } else if pick < 93 {
            let book = BOOKS[(artist % 4) as usize];
            json!({
                "kind": "instant", "type": "read", "source": "hardcover",
                "dedup_key": format!("hardcover:{identity}"),
                "title": book, "duration_s": null,
                "meta": {
                    "source_completion_current": extra % 4 != 0,
                    "time_precision": "day",
                    "source_finished_at": &at[..10],
                    "source_title": book,
                },
            })
        } else {
            let game = GAMES[(artist % 5) as usize];
            json!({
                "kind": "instant", "type": "achievement", "source": "steam",
                "dedup_key": format!("steam:a:{identity}"),
                "title": format!("Başarım {}", title % 30), "duration_s": null,
                "meta": {"game": game},
            })
        };
        for (key, value) in extra_fields.as_object().unwrap() {
            event[key] = value.clone();
        }
        events.push(event);
    }
    events
}

pub fn synth_usage(params: Params) -> Vec<Value> {
    let mut rng = SplitMix64::new(params.seed ^ 0xA5A5_A5A5);
    let start = year_start(params.year);
    let hours = (seconds_in_year(params.year) / 3600) as u64;
    let mut rows: BTreeMap<(String, &str, &str), Value> = BTreeMap::new();
    for _ in 0..params.usage {
        let [hour, kind, name, seconds] = [(); 4].map(|()| rng.next());
        let domain = kind % 2 == 1;
        let label = if domain {
            DOMAINS[(name % 4) as usize]
        } else {
            APPS[(name % 5) as usize]
        };
        let at = start
            .checked_add_seconds(((hour % hours) * 3600) as i64)
            .unwrap()
            .json();
        let kind_name = if domain { "domain" } else { "app" };
        rows.insert(
            (at.clone(), kind_name, label),
            json!({
                "hour": at, "kind": kind_name, "name": label,
                "seconds": 1 + seconds % 3600, "device_id": DEVICE,
            }),
        );
    }
    rows.into_values().collect()
}
