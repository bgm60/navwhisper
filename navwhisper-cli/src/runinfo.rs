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
//! | `bandpass`       | INTEGER | 1 if the band-pass filter was on, else 0          |
//! | `input_rate_hz`  | INTEGER | the sample rate of the audio as it came in        |
//! | `strict_cr_lf`   | INTEGER | 1 if strict CR/LF handling was on, else 0         |
//! | `program_version`| TEXT    | the version of NavWhisper                         |
//!
//! The `navtex_log` table is not touched, so programs that read it are
//! unaffected. An existing database simply gains this table on its next run.
//! A `run_info` table made before the band-pass filter existed gains the
//! `bandpass` column on its next run, and its old rows read 0: the filter
//! was not on, because there was none. Likewise a table made before the
//! sample rate was recorded gains `input_rate_hz`, and its old rows read NULL:
//! the rate is not known. A table made before strict CR/LF handling existed
//! gains `strict_cr_lf`, and its old rows read 0: it was not on, because
//! there was none.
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
    /// Whether the band-pass filter was on.
    pub bandpass: bool,
    /// The sample rate of the audio as it came in, in Hz (the decoder itself
    /// always works at 48000 Hz).
    pub input_rate_hz: u32,
    /// Whether strict CR/LF handling was on.
    pub strict_cr_lf: bool,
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

/// The names of the columns of the `run_info` table.
fn column_names(conn: &Connection) -> Result<Vec<String>, String> {
    let mut statement = conn.prepare(&format!("PRAGMA table_info({TABLE})")).map_err(|e| e.to_string())?;
    let names = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(names)
}

/// The columns added after the table was first made, in the order they were
/// added, each with its definition. Rows already in a table that gets one
/// take its default: 0 for `bandpass` and `strict_cr_lf`, NULL (not known)
/// for `input_rate_hz`.
const ADDED_COLUMNS: [(&str, &str); 3] = [
    ("bandpass", "INTEGER NOT NULL DEFAULT 0"),
    ("input_rate_hz", "INTEGER"),
    ("strict_cr_lf", "INTEGER NOT NULL DEFAULT 0"),
];

/// Brings a `run_info` table made by an earlier version up to date.
fn add_missing_columns(conn: &Connection) -> Result<(), String> {
    for (name, definition) in ADDED_COLUMNS {
        if column_names(conn)?.iter().any(|existing| existing == name) {
            continue;
        }
        let added = conn.execute(&format!("ALTER TABLE {TABLE} ADD COLUMN {name} {definition}"), []);
        // Another copy of the program, started at the same moment on the same
        // database, may have added it first: that is just as good.
        match added {
            Ok(_) => {}
            Err(_) if column_names(conn)?.iter().any(|existing| existing == name) => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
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
             bandpass         INTEGER NOT NULL DEFAULT 0,
             input_rate_hz    INTEGER,
             strict_cr_lf     INTEGER NOT NULL DEFAULT 0,
             program_version  TEXT    NOT NULL);"
    ))
    .map_err(|e| e.to_string())?;
    add_missing_columns(&conn)?;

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
            "INSERT INTO {TABLE} (started_utc, frequency_khz, centre_freq_hz, tones_inverted, bandpass, input_rate_hz, strict_cr_lf, program_version)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"
        ),
        rusqlite::params![
            UtcTime::from_system_time(run.started).db_stamp(),
            run.frequency_khz,
            run.centre_freq_hz,
            i64::from(run.tones_inverted),
            i64::from(run.bandpass),
            i64::from(run.input_rate_hz),
            i64::from(run.strict_cr_lf),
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
            bandpass: false,
            input_rate_hz: 48_000,
            strict_cr_lf: false,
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

    /// The `bandpass` value of every row, oldest first.
    fn bandpass_values(path: &Path) -> Vec<i64> {
        let conn = Connection::open(path).unwrap();
        let mut statement = conn.prepare("SELECT bandpass FROM run_info ORDER BY id").unwrap();
        statement.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    }

    #[test]
    fn whether_the_filter_was_on_is_recorded_for_each_run() {
        let dir = TempDir::new();
        let db = dir.path().join("a.db");
        let mut on = run(Some(518.0));
        on.bandpass = true;
        record_run(&db, &run(Some(518.0)), &describe).unwrap();
        record_run(&db, &on, &describe).unwrap();
        record_run(&db, &run(Some(518.0)), &describe).unwrap();
        assert_eq!(bandpass_values(&db), [0, 1, 0]);
    }

    /// The `input_rate_hz` value of every row, oldest first (NULL is None).
    fn rate_values(path: &Path) -> Vec<Option<i64>> {
        let conn = Connection::open(path).unwrap();
        let mut statement = conn.prepare("SELECT input_rate_hz FROM run_info ORDER BY id").unwrap();
        statement.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    }

    #[test]
    fn the_input_rate_is_recorded_for_each_run() {
        let dir = TempDir::new();
        let db = dir.path().join("a.db");
        let mut resampled = run(Some(518.0));
        resampled.input_rate_hz = 44_100;
        record_run(&db, &run(Some(518.0)), &describe).unwrap();
        record_run(&db, &resampled, &describe).unwrap();
        assert_eq!(rate_values(&db), [Some(48_000), Some(44_100)]);
    }

    /// The `strict_cr_lf` value of every row, oldest first.
    fn strict_values(path: &Path) -> Vec<i64> {
        let conn = Connection::open(path).unwrap();
        let mut statement = conn.prepare("SELECT strict_cr_lf FROM run_info ORDER BY id").unwrap();
        statement.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    }

    #[test]
    fn whether_strict_cr_lf_was_on_is_recorded_for_each_run() {
        let dir = TempDir::new();
        let db = dir.path().join("a.db");
        let mut on = run(Some(518.0));
        on.strict_cr_lf = true;
        record_run(&db, &run(Some(518.0)), &describe).unwrap();
        record_run(&db, &on, &describe).unwrap();
        record_run(&db, &run(Some(518.0)), &describe).unwrap();
        assert_eq!(strict_values(&db), [0, 1, 0]);
        // It is independent of the filter column.
        assert_eq!(bandpass_values(&db), [0, 0, 0]);
    }

    #[test]
    fn a_table_without_the_strict_column_gains_only_that_column() {
        let dir = TempDir::new();
        let db = dir.path().join("prev.db");
        Connection::open(&db)
            .unwrap()
            .execute_batch(
                "CREATE TABLE run_info (
                     id               INTEGER PRIMARY KEY,
                     started_utc      TEXT    NOT NULL,
                     frequency_khz    REAL,
                     centre_freq_hz   REAL    NOT NULL,
                     tones_inverted   INTEGER NOT NULL,
                     bandpass         INTEGER NOT NULL DEFAULT 0,
                     input_rate_hz    INTEGER,
                     program_version  TEXT    NOT NULL);
                 INSERT INTO run_info (started_utc, frequency_khz, centre_freq_hz, tones_inverted, bandpass, input_rate_hz, program_version)
                     VALUES ('2026-11-20 10:00:00', 518.0, 1700.0, 0, 1, 44100, '0.3.0');",
            )
            .unwrap();
        let mut info = run(Some(518.0));
        info.strict_cr_lf = true;
        record_run(&db, &info, &describe).unwrap();
        assert_eq!(strict_values(&db), [0, 1], "the old row was recorded without it, so it reads 0");
        assert_eq!(bandpass_values(&db), [1, 0], "what was there is untouched");
        assert_eq!(rate_values(&db), [Some(44_100), Some(48_000)]);
    }

    /// A `run_info` table as the previous version of the program made it,
    /// with two runs in it.
    fn make_old_database(db: &Path) {
        let conn = Connection::open(db).unwrap();
        conn.execute_batch(
            "CREATE TABLE run_info (
                 id               INTEGER PRIMARY KEY,
                 started_utc      TEXT    NOT NULL,
                 frequency_khz    REAL,
                 centre_freq_hz   REAL    NOT NULL,
                 tones_inverted   INTEGER NOT NULL,
                 program_version  TEXT    NOT NULL);
             INSERT INTO run_info (started_utc, frequency_khz, centre_freq_hz, tones_inverted, program_version)
                 VALUES ('2026-11-01 10:00:00', 518.0, 1700.0, 0, '0.1.0'),
                        ('2026-11-02 10:00:00', 518.0, 1650.0, 1, '0.1.0');",
        )
        .unwrap();
    }

    #[test]
    fn a_table_from_before_the_filter_existed_is_upgraded_and_its_old_rows_read_zero() {
        let dir = TempDir::new();
        let db = dir.path().join("old.db");
        make_old_database(&db);
        let mut info = run(Some(518.0));
        info.bandpass = true;
        let warnings = record_run(&db, &info, &describe).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        // The old rows are as they were, with the filter off; the new row says on.
        assert_eq!(bandpass_values(&db), [0, 0, 1]);
        let conn = Connection::open(&db).unwrap();
        let old: (String, f64, f64, i64, String) = conn
            .query_row(
                "SELECT started_utc, frequency_khz, centre_freq_hz, tones_inverted, program_version FROM run_info WHERE id = 2",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(old, ("2026-11-02 10:00:00".to_string(), 518.0, 1650.0, 1, "0.1.0".to_string()));
        // The sample rate was not recorded then: unknown, not 48000.
        assert_eq!(rate_values(&db), [None, None, Some(48_000)]);
        // A second run does not try to add the columns again.
        record_run(&db, &run(Some(518.0)), &describe).unwrap();
        assert_eq!(bandpass_values(&db), [0, 0, 1, 0]);
        assert_eq!(rate_values(&db), [None, None, Some(48_000), Some(48_000)]);
    }

    #[test]
    fn a_table_that_has_the_filter_column_but_not_the_rate_gains_only_the_rate() {
        let dir = TempDir::new();
        let db = dir.path().join("mid.db");
        Connection::open(&db)
            .unwrap()
            .execute_batch(
                "CREATE TABLE run_info (
                     id               INTEGER PRIMARY KEY,
                     started_utc      TEXT    NOT NULL,
                     frequency_khz    REAL,
                     centre_freq_hz   REAL    NOT NULL,
                     tones_inverted   INTEGER NOT NULL,
                     bandpass         INTEGER NOT NULL DEFAULT 0,
                     program_version  TEXT    NOT NULL);
                 INSERT INTO run_info (started_utc, frequency_khz, centre_freq_hz, tones_inverted, bandpass, program_version)
                     VALUES ('2026-11-10 10:00:00', 518.0, 1700.0, 0, 1, '0.2.0');",
            )
            .unwrap();
        let mut resampled = run(Some(518.0));
        resampled.input_rate_hz = 96_000;
        record_run(&db, &resampled, &describe).unwrap();
        assert_eq!(bandpass_values(&db), [1, 0], "what was there is untouched");
        assert_eq!(rate_values(&db), [None, Some(96_000)]);
    }

    #[test]
    fn the_frequency_check_reads_an_old_table_without_changing_it() {
        let dir = TempDir::new();
        let db = dir.path().join("old.db");
        make_old_database(&db);
        assert_eq!(last_frequency(&db).unwrap(), Some(518.0));
        let conn = Connection::open(&db).unwrap();
        let names = column_names(&conn).unwrap();
        assert!(
            !names.contains(&"bandpass".to_string())
                && !names.contains(&"input_rate_hz".to_string())
                && !names.contains(&"strict_cr_lf".to_string()),
            "reading must not upgrade the table"
        );
        assert!(!dir.path().join("old.db-wal").exists() && !dir.path().join("old.db-shm").exists());
    }

    #[test]
    fn a_table_that_cannot_be_upgraded_is_an_error_not_silently_ignored() {
        // A view called run_info cannot be given a column.
        let dir = TempDir::new();
        let db = dir.path().join("odd.db");
        Connection::open(&db).unwrap().execute_batch("CREATE VIEW run_info AS SELECT 1 AS id;").unwrap();
        let error = record_run(&db, &run(None), &describe).unwrap_err();
        assert!(error.contains("view"), "{error}");
    }

    #[test]
    fn a_table_that_already_has_the_column_is_left_alone() {
        let dir = TempDir::new();
        let db = dir.path().join("a.db");
        record_run(&db, &run(Some(490.0)), &describe).unwrap();
        let conn = Connection::open(&db).unwrap();
        let names = column_names(&conn).unwrap();
        assert_eq!(
            names,
            [
                "id",
                "started_utc",
                "frequency_khz",
                "centre_freq_hz",
                "tones_inverted",
                "bandpass",
                "input_rate_hz",
                "strict_cr_lf",
                "program_version"
            ]
        );
        add_missing_columns(&conn).unwrap();
        assert_eq!(column_names(&conn).unwrap(), names);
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
