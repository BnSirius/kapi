use super::list::{decode_cursor_item_key, list_with_scan_cap};
use super::store::get_raw;
use super::*;
use crate::views::ViewStore;
use crate::{Database, KdfParams, Vault};
use std::collections::HashSet;

const T1: &str = "2026-11-28T10:00:00.000000Z";
const T2: &str = "2026-11-28T11:00:00.000000Z";
const T3: &str = "2026-11-28T12:00:00.000000Z";

fn open_db() -> (tempfile::TempDir, std::sync::Arc<Vault>, Database) {
    let dir = tempfile::tempdir().unwrap();
    let kdf = KdfParams {
        opslimit: 1,
        memlimit: 8192,
    };
    let (vault, _) = Vault::create(dir.path(), "synthetic-pass-1", kdf).unwrap();
    let db = Database::open_with(vault.clone(), dir.path().join("kapi.db"), &|| {
        Ok("dev-local".into())
    })
    .unwrap();
    (dir, vault, db)
}

#[test]
fn upsert_defaults_private_validates_bounds_and_tombstones() {
    let (_dir, _v, db) = open_db();
    assert_eq!(Visibility::default(), Visibility::Private);
    let saved = db
        .transaction(|c| {
            upsert(
                c,
                &UpsertInput {
                    kind: Kind::Show,
                    item_key: "tmdb:1399".into(),
                    title: "  Örnek   Dizi ".into(),
                    rating: Some(9),
                    body: "  Harika sezon.\r\n\r\nİkinci satır.  ".into(),
                    spoiler: true,
                    visibility: Visibility::default(),
                },
                T1,
            )
        })
        .unwrap();
    assert_eq!(saved.visibility, Visibility::Private);
    assert_eq!(saved.title, "Örnek Dizi");
    assert_eq!(saved.body, "Harika sezon.\n\nİkinci satır.");
    assert!(saved.spoiler);

    let err = db.transaction(|c| {
        upsert(
            c,
            &UpsertInput {
                kind: Kind::Movie,
                item_key: "tmdb:550".into(),
                title: "Boş Film".into(),
                rating: None,
                body: "   ".into(),
                spoiler: false,
                visibility: Visibility::Private,
            },
            T1,
        )
    });
    assert!(err.is_err());

    assert!(db
        .transaction(|c| delete(c, Kind::Show, "tmdb:1399", T2))
        .unwrap());
    assert!(!db
        .transaction(|c| delete(c, Kind::Show, "tmdb:1399", T3))
        .unwrap());
    assert!(db
        .read(|c| get(c, Kind::Show, "tmdb:1399"))
        .unwrap()
        .is_none());
    let raw = db
        .read(|c| get_raw(c, Kind::Show, "tmdb:1399"))
        .unwrap()
        .unwrap();
    assert!(raw.tombstone);
    assert_eq!(raw.visibility, Visibility::Private);
    assert_eq!(raw.body, "");
    assert_eq!(raw.title, "");
    assert_eq!(raw.rating, None);
}

#[test]
fn list_public_respects_view_enabled_and_hide_rules() {
    let (_dir, _v, db) = open_db();
    let views = ViewStore::new(&db);
    assert!(matches!(
        db.read(|c| list_public(c, &ListFilter::default())),
        Err(Error::ViewMissing)
    ));
    views
        .update(
            "public",
            "Public",
            &["watch", "game"],
            &[],
            &[],
            Some(true),
            false,
        )
        .unwrap();
    views.rule("public", "show", "Gizli Dizi", false).unwrap();
    views.rule("public", "game", "Gizli Oyun", false).unwrap();
    views.rule("public", "title", "Gizli Film", false).unwrap();

    db.transaction(|c| {
        upsert(
            c,
            &UpsertInput {
                kind: Kind::Movie,
                item_key: "tmdb:1".into(),
                title: "Özel Film".into(),
                rating: Some(8),
                body: "Sadece bana".into(),
                spoiler: false,
                visibility: Visibility::Private,
            },
            T1,
        )?;
        upsert(
            c,
            &UpsertInput {
                kind: Kind::Show,
                item_key: "tmdb:2".into(),
                title: "GİZLİ DİZİ".into(),
                rating: Some(7),
                body: "Engelli dizi".into(),
                spoiler: false,
                visibility: Visibility::Public,
            },
            T1,
        )?;
        upsert(
            c,
            &UpsertInput {
                kind: Kind::Game,
                item_key: "steam:3".into(),
                title: "gizli oyun".into(),
                rating: Some(10),
                body: "Engelli oyun".into(),
                spoiler: false,
                visibility: Visibility::Public,
            },
            T1,
        )?;
        upsert(
            c,
            &UpsertInput {
                kind: Kind::Movie,
                item_key: "tmdb:4".into(),
                title: "Gizli Film".into(),
                rating: Some(6),
                body: "Engelli film".into(),
                spoiler: false,
                visibility: Visibility::Public,
            },
            T1,
        )?;
        upsert(
            c,
            &UpsertInput {
                kind: Kind::Game,
                item_key: "steam:1245620".into(),
                title: "Açık Oyun".into(),
                rating: Some(9),
                body: "Herkese açık".into(),
                spoiler: false,
                visibility: Visibility::Public,
            },
            T2,
        )?;
        Ok(())
    })
    .unwrap();

    let page = db.read(|c| list_public(c, &ListFilter::default())).unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].item_key, "steam:1245620");
}

#[test]
fn merge_lww_is_order_independent_and_local_stamp_wins_over_fast_clock() {
    let (_dir, _v, db) = open_db();
    let make = |title: &str, vis: &str, tomb: bool, changed: &str| ReviewSet {
        kind: "movie".into(),
        item_key: "tmdb:99".into(),
        title: if tomb { "".into() } else { title.into() },
        rating: if tomb { None } else { Some(8) },
        body: if tomb { "".into() } else { "Not".into() },
        spoiler: false,
        visibility: if tomb { "private".into() } else { vis.into() },
        tombstone: tomb,
        created_at: T1.into(),
        updated_at: changed.into(),
        changed_at: changed.into(),
    };
    let r1 = make("Bir", "private", false, T1);
    let r2 = make("İki", "public", false, T3);
    let r_old_tomb = make("", "private", true, T2);
    db.transaction(|c| {
        assert!(merge(c, &r2, "dev-b")?);
        assert!(!merge(c, &r1, "dev-a")?);
        assert!(!merge(c, &r_old_tomb, "dev-c")?);
        Ok(())
    })
    .unwrap();
    let got = db
        .read(|c| get(c, Kind::Movie, "tmdb:99"))
        .unwrap()
        .unwrap();
    assert_eq!(got.title, "İki");
    assert_eq!(got.visibility, Visibility::Public);

    assert!(db
        .transaction(|c| delete(c, Kind::Movie, "tmdb:99", T1))
        .unwrap());
    let raw = db
        .read(|c| get_raw(c, Kind::Movie, "tmdb:99"))
        .unwrap()
        .unwrap();
    assert!(raw.tombstone);
    assert!(raw.changed_at.as_str() > T3);
}

#[test]
fn book_kind_round_trips_and_respects_title_hide_rule() {
    let (_dir, _v, db) = open_db();
    let views = ViewStore::new(&db);
    views
        .update("public", "Public", &["read"], &[], &[], Some(true), false)
        .unwrap();
    views.rule("public", "title", "Gizli Kitap", false).unwrap();

    assert_eq!(Kind::parse("book"), Some(Kind::Book));
    assert_eq!(Kind::Book.name(), "book");

    db.transaction(|c| {
        upsert(
            c,
            &UpsertInput {
                kind: Kind::Book,
                item_key: "hc:42".into(),
                title: "Dune".into(),
                rating: Some(10),
                body: "Klasik bilim kurgu.".into(),
                spoiler: false,
                visibility: Visibility::Public,
            },
            T1,
        )?;
        upsert(
            c,
            &UpsertInput {
                kind: Kind::Book,
                item_key: "hc:43".into(),
                title: "Gizli Kitap".into(),
                rating: Some(5),
                body: "Gizlenmeli.".into(),
                spoiler: false,
                visibility: Visibility::Public,
            },
            T1,
        )?;
        Ok(())
    })
    .unwrap();

    let page = db
        .read(|c| {
            list_public(
                c,
                &ListFilter {
                    kind: Some(Kind::Book),
                    ..ListFilter::default()
                },
            )
        })
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].kind, Kind::Book);
    assert_eq!(page.items[0].item_key, "hc:42");
}

#[test]
fn sql_cursor_pagination_spans_multiple_batches_with_hidden_rows_and_null_ratings() {
    let (_dir, _v, db) = open_db();
    let views = ViewStore::new(&db);
    views
        .update(
            "public",
            "Public",
            &["watch", "game"],
            &[],
            &[],
            Some(true),
            false,
        )
        .unwrap();

    // Insert 75 public reviews: 50 hidden (to force crossing the 32-row batch boundary),
    // 25 visible (mix of rated 1..=10 and NULL ratings, with tied timestamps).
    let mut hidden_keys = HashSet::new();
    let mut visible_keys = HashSet::new();
    db.transaction(|c| {
        for i in 0..75usize {
            let is_hidden = i % 3 != 0;
            let key = format!("tmdb:{i:03}");
            let title = format!("Item {i:03}");
            if is_hidden {
                hidden_keys.insert(key.clone());
            } else {
                visible_keys.insert(key.clone());
            }
            let rating = match i % 5 {
                0 => None,
                r => Some(((i + r) % 10 + 1) as u8),
            };
            let sec = (i % 15) * 3;
            let ts = format!("2026-11-28T10:00:{sec:02}.000000Z");
            upsert(
                c,
                &UpsertInput {
                    kind: if i % 2 == 0 { Kind::Movie } else { Kind::Show },
                    item_key: key,
                    title,
                    rating,
                    body: if rating.is_none() {
                        format!("Yalnız metin {i}")
                    } else {
                        String::new()
                    },
                    spoiler: false,
                    visibility: Visibility::Public,
                },
                &ts,
            )?;
        }
        Ok(())
    })
    .unwrap();
    for key in &hidden_keys {
        views.rule("public", "title", key, false).unwrap();
    }

    for sort in [Sort::Updated, Sort::Rating] {
        let mut cursor = None;
        let mut collected = Vec::new();
        let mut pages = 0;
        loop {
            let page = db
                .read(|c| {
                    list_public(
                        c,
                        &ListFilter {
                            sort,
                            limit: 7,
                            cursor: cursor.clone(),
                            ..ListFilter::default()
                        },
                    )
                })
                .unwrap();
            pages += 1;
            assert!(page.items.len() <= 7);
            if let Some(next) = &page.next_cursor {
                let cursor_key = decode_cursor_item_key(next, sort).unwrap();
                assert!(!hidden_keys.contains(&cursor_key));
                assert_eq!(cursor_key, page.items.last().unwrap().item_key);
            }
            collected.extend(page.items);
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        assert!(pages >= 4);
        assert_eq!(collected.len(), visible_keys.len());
        let seen: HashSet<_> = collected.iter().map(|r| r.item_key.clone()).collect();
        assert_eq!(seen, visible_keys);

        for pair in collected.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            match sort {
                Sort::Updated => {
                    let ka = (
                        std::cmp::Reverse(a.updated_at.as_str()),
                        a.kind.name(),
                        a.item_key.as_str(),
                    );
                    let kb = (
                        std::cmp::Reverse(b.updated_at.as_str()),
                        b.kind.name(),
                        b.item_key.as_str(),
                    );
                    assert!(ka < kb, "updated order broken: {a:?} before {b:?}");
                }
                Sort::Rating => {
                    let ka = (
                        a.rating.is_none(),
                        std::cmp::Reverse(a.rating.unwrap_or(0)),
                        std::cmp::Reverse(a.updated_at.as_str()),
                        a.kind.name(),
                        a.item_key.as_str(),
                    );
                    let kb = (
                        b.rating.is_none(),
                        std::cmp::Reverse(b.rating.unwrap_or(0)),
                        std::cmp::Reverse(b.updated_at.as_str()),
                        b.kind.name(),
                        b.item_key.as_str(),
                    );
                    assert!(ka < kb, "rating order broken: {a:?} before {b:?}");
                }
            }
        }
        if sort == Sort::Rating {
            let first_null = collected.iter().position(|r| r.rating.is_none()).unwrap();
            assert!(collected[first_null..].iter().all(|r| r.rating.is_none()));
            assert!(collected[..first_null].iter().all(|r| r.rating.is_some()));
        }
    }
}

#[test]
fn visible_to_view_and_list_enforce_view_event_types() {
    let (_dir, _v, db) = open_db();
    let views = ViewStore::new(&db);
    let owner = views.resolve("owner").unwrap();
    let listen_only = views
        .create("listen-only", &["listen"], &[], &[], false)
        .unwrap();
    let watch_only = views
        .create("watch-only", &["watch"], &[], &[], false)
        .unwrap();
    views
        .update("public", "Public", &["watch"], &[], &[], Some(true), false)
        .unwrap();

    db.transaction(|c| {
        for (kind, key, title) in [
            (Kind::Show, "tmdb:10", "Public Show"),
            (Kind::Movie, "tmdb:20", "Public Movie"),
            (Kind::Game, "steam:30", "Public Game"),
            (Kind::Book, "hc:40", "Public Book"),
        ] {
            upsert(
                c,
                &UpsertInput {
                    kind,
                    item_key: key.into(),
                    title: title.into(),
                    rating: Some(8),
                    body: "Açık inceleme".into(),
                    spoiler: false,
                    visibility: Visibility::Public,
                },
                T1,
            )?;
        }
        Ok(())
    })
    .unwrap();

    // Owner sees all 4 kinds.
    let owner_page = db
        .read(|c| list(c, &owner, &ListFilter::default()))
        .unwrap();
    assert_eq!(owner_page.items.len(), 4);

    // Listen-only view cannot see any review via list or direct get_for_view.
    let listen_page = db
        .read(|c| list(c, &listen_only, &ListFilter::default()))
        .unwrap();
    assert!(listen_page.items.is_empty());
    for (kind, key) in [
        (Kind::Show, "tmdb:10"),
        (Kind::Movie, "tmdb:20"),
        (Kind::Game, "steam:30"),
        (Kind::Book, "hc:40"),
    ] {
        assert!(db
            .read(|c| get_for_view(c, &listen_only, kind, key))
            .unwrap()
            .is_none());
    }

    // Watch-only view sees show & movie, never game or book.
    let watch_page = db
        .read(|c| list(c, &watch_only, &ListFilter::default()))
        .unwrap();
    let watch_kinds: HashSet<Kind> = watch_page.items.iter().map(|r| r.kind).collect();
    assert_eq!(watch_kinds, HashSet::from([Kind::Show, Kind::Movie]));
    assert!(db
        .read(|c| get_for_view(c, &watch_only, Kind::Game, "steam:30"))
        .unwrap()
        .is_none());
    assert!(db
        .read(|c| get_for_view(c, &watch_only, Kind::Book, "hc:40"))
        .unwrap()
        .is_none());
    assert!(db
        .read(|c| get_for_view(c, &watch_only, Kind::Show, "tmdb:10"))
        .unwrap()
        .is_some());

    // Public view configured with `["watch"]` only exposes show & movie.
    let pub_page = db.read(|c| list_public(c, &ListFilter::default())).unwrap();
    let pub_kinds: HashSet<Kind> = pub_page.items.iter().map(|r| r.kind).collect();
    assert_eq!(pub_kinds, HashSet::from([Kind::Show, Kind::Movie]));
}

#[test]
fn list_respects_max_scan_rows_cap() {
    let (_dir, _v, db) = open_db();
    let views = ViewStore::new(&db);
    views
        .update("public", "Public", &["watch"], &[], &[], Some(true), false)
        .unwrap();

    // Insert 40 newer hidden rows and 1 older visible row at index 0 (oldest).
    db.transaction(|c| {
        for i in 0..41usize {
            let key = format!("tmdb:{i:03}");
            let title = if i == 0 {
                "Visible Tail".to_owned()
            } else {
                format!("Hidden {i:03}")
            };
            // i = 0 is oldest, i = 40 is newest so newest-first scans hidden rows first.
            let ts = format!("2026-11-28T10:{i:02}:00.000000Z");
            upsert(
                c,
                &UpsertInput {
                    kind: Kind::Movie,
                    item_key: key,
                    title,
                    rating: Some(8),
                    body: "Metin".into(),
                    spoiler: false,
                    visibility: Visibility::Public,
                },
                &ts,
            )?;
        }
        Ok(())
    })
    .unwrap();
    for i in 1..41usize {
        views
            .rule("public", "title", &format!("Hidden {i:03}"), false)
            .unwrap();
    }
    let public_view = views.resolve("public").unwrap();

    // Scan cap of 20 stops before reaching the 41st row (returns empty without leaking hidden keys).
    let capped = db
        .read(|c| list_with_scan_cap(c, &public_view, &ListFilter::default(), 20))
        .unwrap();
    assert!(capped.items.is_empty());
    assert!(capped.next_cursor.is_none());

    // Higher cap reaches the visible tail row cleanly.
    let uncapped = db
        .read(|c| list_with_scan_cap(c, &public_view, &ListFilter::default(), 64))
        .unwrap();
    assert_eq!(uncapped.items.len(), 1);
    assert_eq!(uncapped.items[0].item_key, "tmdb:000");
    assert_eq!(MAX_SCAN_ROWS, 4096);
}
