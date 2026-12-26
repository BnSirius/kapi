//! `kapi import` integration tests on temporary encrypted vaults with 100% synthetic fixtures.
use kapi_server::{run, Env};
use kapi_store::ingest::Ingest;
use kapi_store::{Database, KdfParams, Vault};
use serde_json::Value;
use std::cell::RefCell;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

const PASSWORD: &str = "synthetic-import-password-1";

const KDF: KdfParams = KdfParams {
    opslimit: 1,
    memlimit: 8192,
};

#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Sink {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

fn cli(args: &[&str], passwords: &[&str]) -> (i32, String, String) {
    let queue = Rc::new(RefCell::new(
        passwords
            .iter()
            .map(|p| (*p).to_owned())
            .collect::<Vec<_>>(),
    ));
    let (out, err) = (Sink::default(), Sink::default());
    let next = Rc::clone(&queue);
    let mut env = Env {
        prompt: Box::new(move |_| {
            let mut q = queue.borrow_mut();
            if q.is_empty() {
                String::new()
            } else {
                q.remove(0)
            }
        }),
        line: Box::new(move |_| {
            let mut q = next.borrow_mut();
            if q.is_empty() {
                String::new()
            } else {
                q.remove(0)
            }
        }),
        kdf: KDF,
        out: Box::new(out.clone()),
        err: Box::new(err.clone()),
    };
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let code = run(&args, &mut env);
    (code, out.text(), err.text())
}

fn init_vault(data_dir: &Path) {
    let (code, _, err) = cli(
        &["init", "--data-dir", data_dir.to_str().unwrap()],
        &[PASSWORD, PASSWORD],
    );
    assert_eq!(code, 0, "init failed: {err}");
}

fn count_events(data_dir: &Path) -> i64 {
    let vault = Vault::open(data_dir).unwrap();
    vault.unlock(PASSWORD).unwrap();
    let db = Database::open(Arc::clone(&vault), data_dir.join("kapi.db")).unwrap();
    let count: i64 = db
        .read(|c| c.one("SELECT COUNT(*) FROM events", [], |r| r.get(0)))
        .unwrap()
        .unwrap_or(0);
    vault.lock();
    count
}

fn event_titles(data_dir: &Path) -> Vec<String> {
    let vault = Vault::open(data_dir).unwrap();
    vault.unlock(PASSWORD).unwrap();
    let db = Database::open(Arc::clone(&vault), data_dir.join("kapi.db")).unwrap();
    let titles: Vec<String> = db
        .read(|c| c.all("SELECT title FROM events ORDER BY title", [], |r| r.get(0)))
        .unwrap();
    vault.lock();
    titles
}

#[test]
fn dry_run_real_import_and_idempotent_rerun() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("vault");
    init_vault(&data);

    let fixture_path = dir.path().join("spotify_fixture.json");
    fs::write(
        &fixture_path,
        r#"[
            {
                "ts": "2024-06-15T10:00:00Z",
                "ms_played": 200000,
                "master_metadata_track_name": "Synthetic Dawn",
                "master_metadata_album_artist_name": "Fixture Band",
                "master_metadata_album_album_name": "Alpha",
                "spotify_track_uri": "spotify:track:0000000000000000000001"
            },
            {
                "ts": "2024-06-15T10:05:00Z",
                "ms_played": 180000,
                "master_metadata_track_name": "Synthetic Dusk",
                "master_metadata_album_artist_name": "Fixture Band",
                "master_metadata_album_album_name": "Alpha",
                "spotify_track_uri": "spotify:track:0000000000000000000002"
            },
            {
                "ts": "2024-06-15T10:09:00Z",
                "ms_played": 12000,
                "master_metadata_track_name": "Skipped Short",
                "master_metadata_album_artist_name": "Fixture Band"
            }
        ]"#,
    )
    .unwrap();

    // 1) --dry-run must write 0 events and report parsed=2, skipped=1.
    let (code, out, err) = cli(
        &[
            "import",
            "--data-dir",
            data.to_str().unwrap(),
            "--format",
            "spotify",
            "--input",
            fixture_path.to_str().unwrap(),
            "--dry-run",
            "--json",
        ],
        &[PASSWORD],
    );
    assert_eq!(code, 0, "dry-run failed: {err}");
    let report: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(report["format"], "spotify");
    assert_eq!(report["parsed"], 2);
    assert_eq!(report["inserted"], 0);
    assert_eq!(report["duplicates"], 0);
    assert_eq!(report["skipped"], 1);
    assert_eq!(report["filtered_by_rules"], 0);
    assert_eq!(report["dry_run"], true);
    assert_eq!(count_events(&data), 0);

    // 2) Real import writes both valid events.
    let (code, out, err) = cli(
        &[
            "import",
            "--data-dir",
            data.to_str().unwrap(),
            "--format",
            "spotify",
            "--input",
            fixture_path.to_str().unwrap(),
            "--json",
        ],
        &[PASSWORD],
    );
    assert_eq!(code, 0, "real import failed: {err}");
    let report: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(report["parsed"], 2);
    assert_eq!(report["inserted"], 2);
    assert_eq!(report["duplicates"], 0);
    assert_eq!(report["skipped"], 1);
    assert_eq!(report["filtered_by_rules"], 0);
    assert_eq!(report["dry_run"], false);
    assert_eq!(count_events(&data), 2);

    // 3) Re-running with the same file is completely idempotent: 0 new events, 2 duplicates.
    let (code, out, err) = cli(
        &[
            "import",
            "--data-dir",
            data.to_str().unwrap(),
            "--format",
            "spotify",
            "--input",
            fixture_path.to_str().unwrap(),
            "--json",
        ],
        &[PASSWORD],
    );
    assert_eq!(code, 0, "idempotent rerun failed: {err}");
    let report: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(report["parsed"], 2);
    assert_eq!(report["inserted"], 0);
    assert_eq!(report["duplicates"], 2);
    assert_eq!(report["skipped"], 1);
    assert_eq!(report["filtered_by_rules"], 0);
    assert_eq!(count_events(&data), 2);
}

#[test]
fn never_store_rules_block_matching_imported_events() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("vault");
    init_vault(&data);

    // Add a never-store rule blocking artist "Blocked Artist" and game "Secret Game".
    {
        let vault = Vault::open(&data).unwrap();
        vault.unlock(PASSWORD).unwrap();
        let db = Arc::new(Database::open(Arc::clone(&vault), data.join("kapi.db")).unwrap());
        let ingest = Ingest::new(Arc::clone(&db));
        ingest.add_store_rule("artist", "Blocked Artist").unwrap();
        ingest.add_store_rule("game", "Secret Game").unwrap();
        vault.lock();
    }

    let spotify_path = dir.path().join("spotify_rules.json");
    fs::write(
        &spotify_path,
        r#"[
            {
                "ts": "2024-07-01T12:00:00Z",
                "ms_played": 180000,
                "master_metadata_track_name": "Allowed Song",
                "master_metadata_album_artist_name": "Allowed Artist"
            },
            {
                "ts": "2024-07-01T12:10:00Z",
                "ms_played": 180000,
                "master_metadata_track_name": "Private Track",
                "master_metadata_album_artist_name": "Blocked Artist"
            }
        ]"#,
    )
    .unwrap();

    let (code, out, err) = cli(
        &[
            "import",
            "--data-dir",
            data.to_str().unwrap(),
            "--format",
            "spotify",
            "--input",
            spotify_path.to_str().unwrap(),
            "--json",
        ],
        &[PASSWORD],
    );
    assert_eq!(code, 0, "spotify rule test failed: {err}");
    let report: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(report["parsed"], 2);
    assert_eq!(report["inserted"], 1);
    assert_eq!(report["filtered_by_rules"], 1);
    assert_eq!(report["duplicates"], 0);

    let backloggd_path = dir.path().join("backloggd_rules.csv");
    fs::write(
        &backloggd_path,
        "Name,Rating,Status,Playtime,Date\n\
         Public Game,4.5,Completed,10h,2024-07-02\n\
         Secret Game,5.0,Completed,25h,2024-07-03\n",
    )
    .unwrap();

    let (code, out, err) = cli(
        &[
            "import",
            "--data-dir",
            data.to_str().unwrap(),
            "--format",
            "backloggd",
            "--input",
            backloggd_path.to_str().unwrap(),
            "--json",
        ],
        &[PASSWORD],
    );
    assert_eq!(code, 0, "backloggd rule test failed: {err}");
    let report: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(report["parsed"], 2);
    assert_eq!(report["inserted"], 1);
    assert_eq!(report["filtered_by_rules"], 1);

    assert_eq!(
        event_titles(&data),
        vec!["Allowed Song".to_owned(), "Public Game".to_owned()]
    );
}

#[test]
fn imports_all_remaining_formats_and_validates_cli_errors() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("vault");
    init_vault(&data);

    let fixtures = [
        (
            "goodreads",
            "goodreads.csv",
            "Book Id,Title,Author,My Rating,Date Read,Exclusive Shelf\n\
             201,Synthetic Book,Author One,5,2024/03/10,read\n",
            2usize, // read + rating
        ),
        (
            "storygraph",
            "storygraph.csv",
            "Title,Authors,Read Status,Last Date Read,Star Rating\n\
             Graph Novel,Author Two,read,2024/04/15,4.25\n",
            1usize,
        ),
        (
            "letterboxd",
            "letterboxd_diary.csv",
            "Date,Name,Year,Letterboxd URI,Rating,Rewatch,Watched Date\n\
             2024-05-01,Synth Cinema,2020,https://boxd.it/s1,4.0,,2024-05-01\n",
            2usize, // watch + rating
        ),
        (
            "hltb",
            "hltb.json",
            r#"[{"game_id": 77, "game_name": "Synth RPG", "comp_main": 14400, "platform": "PC", "comp_date": "2024-06-01"}]"#,
            1usize,
        ),
    ];

    let mut expected_total = 0i64;
    for (format, filename, content, expected_inserted) in fixtures {
        let path = dir.path().join(filename);
        fs::write(&path, content).unwrap();
        let (code, out, err) = cli(
            &[
                "import",
                "--data-dir",
                data.to_str().unwrap(),
                "--format",
                format,
                "--input",
                path.to_str().unwrap(),
            ],
            &[PASSWORD],
        );
        assert_eq!(code, 0, "format {format} failed: {err}");
        assert!(
            out.contains(&format!("({format})"))
                && out.contains(&format!("{expected_inserted} eklendi")),
            "unexpected summary for {format}: {out}"
        );
        expected_total += expected_inserted as i64;
    }
    assert_eq!(count_events(&data), expected_total);

    // Unknown format returns exit 2 without touching vault.
    let dummy = dir.path().join("dummy.csv");
    fs::write(&dummy, "Title\nA\n").unwrap();
    let (code, _, err) = cli(
        &[
            "import",
            "--data-dir",
            data.to_str().unwrap(),
            "--format",
            "unknown",
            "--input",
            dummy.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(code, 2);
    assert!(err.contains("--format"));

    // Missing input file fails before prompting.
    let (code, _, err) = cli(
        &[
            "import",
            "--data-dir",
            data.to_str().unwrap(),
            "--format",
            "spotify",
            "--input",
            dir.path().join("missing.json").to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(code, 2);
    assert!(err.contains("okunamadı"));
}
