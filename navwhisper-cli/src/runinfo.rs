//! A record of each run in the database: the `run_info` table.
//!
//! Every time the program starts logging to a database it adds one row to
//! `run_info`, so a database file says what it was recorded with:
//!
//! | column           | type    | holds                                             |
//! |------------------|---------|---------------------------------------------------|
//! | `id`             | INTEGER | row number, in order (the primary key)            |
//! | `started_utc`    | TEXT    | `YYYY-MM-DD HH:MM:SS`, when the run started       |
//! | `frequency_khz`  | REAL    | the frequency label, or NULL if the run had none  |
//! | `centre_freq_hz` | REAL    | the audio centre frequency of the two tones       |
//! | `tones_inverted` | INTEGER | 1 if mark was the lower tone, else 0              |
//! | `program_version`| TEXT    | the version of NavWhisper                         |
//!
//! The `navtex_log` table is not touched, so programs that read it are
//! unaffected. An existing database simply gains this table on its next run.
//!
//! Each database is meant to hold one frequency. If a run's label differs
//! from the one the database was last used for, a warning is returned, so a
//! profile pointed at the wrong database is noticed before it adds lines.

use crate::sqlitelog::DEFAULT_BUSY_TIMEOUT;
use crate::utc::UtcTime;
use rusqlite::Connection;
use std::path::Path;
use std::time::SystemTime;

const TABLE: &str = "run_info";

/// Two frequencies closer than this (kHz) are the same.
const SAME_FREQUENCY: f64 = 1e-9;

/// What is recorded about one run.
pub struct RunInfo {
    pub started: SystemTime,
    /// The frequency label in kHz, if the run has one.
    pub frequency_khz: Option<f64>,
    pub centre_freq_hz: f64,
    pub tones_inverted: bool,
}

/// The warning for a run labelled `now` on a database last used for `last`,
/// if there is cause for one. Shared by the real run and `--check-config`,
/// so they always say the same thing.
pub fn mismatch_warning(
    path: &Path,
    last: Option<f64>,
    now: Option<f64>,
    describe: &dyn Fn(f64) -> String,
) -> Option<String> {
    match (last, now) {
        (Some(before), Some(now)) if (before - now).abs() >= SAME_FREQUENCY => Some(format!(
            "{} was last used for {} but this run is labelled {}. \
             Check that db_file is the database you meant.",
            path.display(),
            describe(before),
            describe(now)
        )),
        (Some(before), None) => Some(format!(
            "{} was last used for {} but this run has no frequency label. \
             Set frequency in the profile (or use --frequency) to label it.",
            path.display(),
            describe(before)
        )),
        _ => None,
    }
}

/// Opens a database to read it and leave everything exactly as it is.
///
/// SQLite makes `-wal` and `-shm` files beside a WAL-mode database even for
/// a read-only connection, and leaves them behind. So when the database is
/// not in use (there is no `-wal` file) it is opened as `immutable`, which
/// reads the one file and makes nothing. When there is a `-wal` file, some
/// program may be writing, so it is opened normally and read-only: the files
/// it needs are there already, and its recent rows are seen.
fn open_to_read(path: &Path) -> Result<Connection, rusqlite::Error> {
    use rusqlite::OpenFlags;
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    if Path::new(&wal).exists() {
        return Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY);
    }
    let uri = immutable_uri(&std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()));
    Connection::open_with_flags(uri, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI)
}

/// The SQLite URI that opens the file at the absolute `path` as immutable.
/// Only letters, digits and `-_.~/:` are left as they are; every other byte
/// is written as `%XX`. A Windows path (`C:\a b\c.db`) becomes
/// `file:///C:/a%20b/c.db`, as SQLite asks.
fn immutable_uri(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut encoded = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~/:".contains(&byte) {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    let on_a_drive = encoded.as_bytes().get(1) == Some(&b':');
    let prefix = if on_a_drive { "file:///" } else { "file://" };
    format!("{prefix}{encoded}?immutable=1")
}

/// The frequency the database at `path` was last used for (ignoring runs
/// with no label), read without changing anything. `None` if it has never
/// been labelled, or has no `run_info` table yet.
pub fn last_frequency(path: &Path) -> Result<Option<f64>, rusqlite::Error> {
    let conn = open_to_read(path)?;
    conn.busy_timeout(DEFAULT_BUSY_TIMEOUT)?;
    let has_table: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [TABLE],
        |row| row.get(0),
    )?;
    if !has_table {
        return Ok(None);
    }
    match conn.query_row(
        &format!("SELECT frequency_khz FROM {TABLE} WHERE frequency_khz IS NOT NULL ORDER BY id DESC LIMIT 1"),
        [],
        |row| row.get(0),
    ) {
        Ok(f) => Ok(Some(f)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Adds a row for `run` to the database at `path` (making the table if
/// needed) and returns any warnings about it. `describe` writes a frequency
/// the way the program shows it (`518 kHz`).
///
/// An error means the run could not be recorded; the caller can carry on
/// logging without it.
pub fn record_run(path: &Path, run: &RunInfo, describe: &dyn Fn(f64) -> String) -> Result<Vec<String>, String> {
    let conn = Connection::open(path).map_err(|e| e.to_string())?;
    conn.busy_timeout(DEFAULT_BUSY_TIMEOUT).map_err(|e| e.to_string())?;
    conn.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS {TABLE} (
             id               INTEGER PRIMARY KEY,
             started_utc      TEXT    NOT NULL,
             frequency_khz    REAL,
             centre_freq_hz   REAL    NOT NULL,
             tones_inverted   INTEGER NOT NULL,
             program_version  TEXT    NOT NULL);"
    ))
    .map_err(|e| e.to_string())?;

    // The frequency this database was last used for, ignoring unlabelled runs.
    let last: Option<f64> = conn
        .query_row(
            &format!("SELECT frequency_khz FROM {TABLE} WHERE frequency_khz IS NOT NULL ORDER BY id DESC LIMIT 1"),
            [],
            |row| row.get(0),
        )
        .map(Some)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(other),
        })
        .map_err(|e| e.to_string())?;

    let warnings: Vec<String> = mismatch_warning(path, last, run.frequency_khz, describe).into_iter().collect();

    conn.execute(
        &format!(
            "INSERT INTO {TABLE} (started_utc, frequency_khz, centre_freq_hz, tones_inverted, program_version)
             VALUES (?1, ?2, ?3, ?4, ?5)"
        ),
        rusqlite::params![
            UtcTime::from_system_time(run.started).db_stamp(),
            run.frequency_khz,
            run.centre_freq_hz,
            i64::from(run.tones_inverted),
            env!("CARGO_PKG_VERSION"),
        ],
    )
    .map_err(|e| e.to_string())?;
    conn.close().map_err(|(_, e)| e.to_string())?;
    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_immutable_uri_is_written_as_sqlite_asks() {
        let uri = |p: &str| immutable_uri(Path::new(p));
        assert_eq!(uri("/home/me/navtex.db"), "file:///home/me/navtex.db?immutable=1");
        assert_eq!(uri("/home/my logs/a#b?c%d.db"), "file:///home/my%20logs/a%23b%3Fc%25d.db?immutable=1");
        assert_eq!(uri("C:\\Users\\Me Too\\navtex.db"), "file:///C:/Users/Me%20Too/navtex.db?immutable=1");
        assert_eq!(uri("/data/caf\u{e9}.db"), "file:///data/caf%C3%A9.db?immutable=1");
    }

    use crate::sqlitelog::SqliteLogSink;
    use crate::testutil::TempDir;
    use std::time::{Duration, UNIX_EPOCH};

    fn describe(f: f64) -> String {
        format!("{f} kHz")
    }

    fn run(frequency_khz: Option<f64>) -> RunInfo {
        RunInfo {
            started: UNIX_EPOCH + Duration::from_secs(1_792_345_000),
            frequency_khz,
            centre_freq_hz: 1700.0,
            tones_inverted: false,
        }
    }

    type Row = (String, Option<f64>, f64, i64, String);

    fn rows(path: &Path) -> Vec<Row> {
        let conn = Connection::open(path).unwrap();
        let mut statement = conn
            .prepare("SELECT started_utc, frequency_khz, centre_freq_hz, tones_inverted, program_version FROM run_info ORDER BY id")
            .unwrap();
        statement
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn a_run_is_recorded_with_its_settings() {
        let dir = TempDir::new();
        let db = dir.path().join("a.db");
        let mut info = run(Some(518.0));
        info.tones_inverted = true;
        info.centre_freq_hz = 1500.0;
        let warnings = record_run(&db, &info, &describe).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let want: Vec<Row> =
            vec![("2026-10-18 17:36:40".into(), Some(518.0), 1500.0, 1, env!("CARGO_PKG_VERSION").into())];
        assert_eq!(rows(&db), want);
    }

    #[test]
    fn a_run_with_no_label_stores_null_and_warns_of_nothing_in_a_new_database() {
        let dir = TempDir::new();
        let db = dir.path().join("a.db");
        assert!(record_run(&db, &run(None), &describe).unwrap().is_empty());
        assert!(record_run(&db, &run(None), &describe).unwrap().is_empty());
        let stored = rows(&db);
        assert_eq!(stored.len(), 2);
        assert!(stored.iter().all(|r| r.1.is_none()));
    }

    #[test]
    fn the_same_frequency_again_gives_no_warning_and_adds_a_row_each_time() {
        let dir = TempDir::new();
        let db = dir.path().join("a.db");
        for _ in 0..3 {
            assert!(record_run(&db, &run(Some(490.0)), &describe).unwrap().is_empty());
        }
        assert_eq!(rows(&db).len(), 3);
        // A label that differs only by rounding noise is the same frequency.
        assert!(record_run(&db, &run(Some(490.0 + 1e-12)), &describe).unwrap().is_empty());
    }

    #[test]
    fn a_different_frequency_gives_a_warning_naming_both_and_the_database() {
        let dir = TempDir::new();
        let db = dir.path().join("a.db");
        record_run(&db, &run(Some(490.0)), &describe).unwrap();
        let warnings = record_run(&db, &run(Some(518.0)), &describe).unwrap();
        assert_eq!(warnings.len(), 1);
        let text = &warnings[0];
        assert!(text.contains("490 kHz") && text.contains("518 kHz"), "{text}");
        assert!(text.contains(db.to_str().unwrap()), "{text}");
        // The run is recorded all the same, and is now what the database was last used for.
        assert_eq!(rows(&db).len(), 2);
        assert!(record_run(&db, &run(Some(518.0)), &describe).unwrap().is_empty());
    }

    #[test]
    fn no_label_after_a_labelled_run_warns_but_a_first_label_after_unlabelled_runs_does_not() {
        let dir = TempDir::new();
        let db = dir.path().join("a.db");
        record_run(&db, &run(None), &describe).unwrap();
        assert!(record_run(&db, &run(Some(518.0)), &describe).unwrap().is_empty());
        let warnings = record_run(&db, &run(None), &describe).unwrap();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("518 kHz") && warnings[0].contains("no frequency label"), "{}", warnings[0]);
        // An unlabelled run does not erase what the database was last used for.
        assert_eq!(record_run(&db, &run(Some(490.0)), &describe).unwrap().len(), 1);
    }

    #[test]
    fn the_log_table_and_its_rows_are_left_alone() {
        let dir = TempDir::new();
        let db = dir.path().join("a.db");
        // A database as the sink makes it, holding one line.
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE navtex_log (id INTEGER PRIMARY KEY, utc_timestamp TEXT NOT NULL,
                     signal_strength INTEGER NOT NULL, text_output TEXT NOT NULL);
                 CREATE INDEX navtex_log_utc_timestamp ON navtex_log (utc_timestamp);
                 INSERT INTO navtex_log (utc_timestamp, signal_strength, text_output)
                     VALUES ('2026-10-18 17:36:36', 42, 'EXISTING LINE');",
            )
            .unwrap();
        }
        record_run(&db, &run(Some(518.0)), &describe).unwrap();
        let conn = Connection::open(&db).unwrap();
        let columns: Vec<String> = conn
            .prepare("PRAGMA table_info(navtex_log)")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(columns, ["id", "utc_timestamp", "signal_strength", "text_output"]);
        let text: String = conn.query_row("SELECT text_output FROM navtex_log", [], |r| r.get(0)).unwrap();
        assert_eq!(text, "EXISTING LINE");
    }

    #[test]
    fn it_works_beside_the_log_sink_on_the_same_database() {
        let dir = TempDir::new();
        let db = dir.path().join("a.db");
        let mut sink = SqliteLogSink::create(&db).unwrap();
        assert!(record_run(&db, &run(Some(518.0)), &describe).unwrap().is_empty());
        crate::lines::LineSink::close(&mut sink).unwrap();
        assert_eq!(rows(&db).len(), 1);
    }

    #[test]
    fn a_database_that_cannot_be_opened_is_an_error_not_a_panic() {
        let dir = TempDir::new();
        let blocked = dir.path().join("no_such_folder").join("a.db");
        assert!(record_run(&blocked, &run(None), &describe).is_err());
    }
}
