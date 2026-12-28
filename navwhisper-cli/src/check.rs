//! `--check-config`: shows the settings a profile resolves to and checks what
//! they need, without opening the sound card, writing a log or changing a
//! database.
//!
//! The report is built from plain values, so it is tested without a sound
//! card: the list of sound inputs is handed in, not looked up here.

use crate::audio::{self, InputInfo};
use crate::config::{fmt_g, py_float_repr, Device, Mode, Profile, SETTING_DOCS};
use crate::runinfo;
use crate::source::AudioSource;
use crate::wav::WavSource;
use std::path::Path;

/// The room left for a value before the note saying where it came from.
const VALUE_WIDTH: usize = 16;

/// The width of the margin that holds ok, warning or PROBLEM.
const LABEL_WIDTH: usize = 11;

/// The sample rate the decoder takes.
const RATE: u32 = 48000;

/// Where a setting's value came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Origin {
    File,
    CommandLine,
    Default,
}

/// Everything the report is made from.
pub struct Inputs<'a> {
    pub profile: &'a Profile,
    /// The profile's name and the settings file it came from; `None` when
    /// the built-in defaults are used (`--wav FILE` with no profile).
    pub source: Option<(&'a str, &'a str)>,
    /// The settings the file gave a value to.
    pub set_keys: &'a [String],
    /// The settings the command line changed.
    pub overridden: &'a [&'a str],
    /// Warnings found while loading the profile.
    pub warnings: &'a [String],
    /// The sound inputs, when the profile is live. `Err` is the reason the
    /// system gave for not listing them.
    pub devices: Option<Result<Vec<InputInfo>, String>>,
}

/// The finished report.
pub struct Report {
    pub text: String,
    pub problems: usize,
    pub warnings: usize,
}

impl Report {
    /// Whether the report says `text`, wherever it was wrapped.
    pub fn says(&self, text: &str) -> bool {
        let flat = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        flat(&self.text).contains(&flat(text))
    }
}

enum Level {
    Ok,
    Warning,
    Problem,
}

struct Check {
    level: Level,
    text: String,
}

fn ok(text: impl Into<String>) -> Check {
    Check { level: Level::Ok, text: text.into() }
}
fn warning(text: impl Into<String>) -> Check {
    Check { level: Level::Warning, text: text.into() }
}
fn problem(text: impl Into<String>) -> Check {
    Check { level: Level::Problem, text: text.into() }
}

fn quoted(text: &str) -> String {
    format!("\"{text}\"")
}

fn optional(value: &Option<String>) -> String {
    value.as_deref().map_or_else(|| "none".to_string(), quoted)
}

/// A setting's value as the guide's defaults write it. A test ties this to
/// the guide for every setting.
pub fn value_text(profile: &Profile, key: &str) -> String {
    match key {
        "mode" => quoted(if profile.mode == Mode::Live { "live" } else { "file" }),
        "wav_file" => optional(&profile.wav_file),
        "device" => match &profile.device {
            None => "none".to_string(),
            Some(Device::Index(i)) => i.to_string(),
            Some(Device::Name(name)) => quoted(name),
        },
        "log_dir" => optional(&profile.log_dir),
        "db_file" => optional(&profile.db_file),
        "quiet" => profile.quiet.to_string(),
        "frequency" => profile.frequency_khz.map_or_else(|| "none".to_string(), fmt_g),
        "centre_freq" => py_float_repr(profile.centre_freq),
        "tones_inverted" => profile.tones_inverted.to_string(),
        "bandpass" => profile.bandpass.to_string(),
        "strict_cr_lf" => profile.strict_cr_lf.to_string(),
        "idle_test" => profile.idle_test.to_string(),
        "min_quality" => profile.min_quality.to_string(),
        "min_quality_hold" => profile.min_quality_hold.to_string(),
        "loop_gain" => py_float_repr(profile.loop_gain),
        "signal_quality_window" => profile.signal_quality_window.to_string(),
        "sample_rate" => profile.sample_rate.to_string(),
        other => panic!("no value text for the setting {other}"),
    }
}

fn describe_frequency(f: f64) -> String {
    format!("{} kHz", fmt_g(f))
}

/// Makes the report.
pub fn report(inputs: &Inputs) -> Report {
    let profile = inputs.profile;
    let mut out = String::new();

    match inputs.source {
        Some((name, file)) => {
            let full = std::path::absolute(file).unwrap_or_else(|_| file.into());
            out.push_str(&format!("Settings file: {}\n", full.display()));
            out.push_str(&format!("Profile:       {name}\n"));
        }
        None => out.push_str("Settings file: none used (the built-in defaults, with --wav)\n"),
    }

    out.push_str("\nSettings in use:\n");
    for doc in SETTING_DOCS {
        let key = doc.key;
        let origin = if inputs.overridden.contains(&key) {
            Origin::CommandLine
        } else if inputs.set_keys.iter().any(|k| k == key) {
            Origin::File
        } else {
            Origin::Default
        };
        let note = match origin {
            Origin::File => "",
            Origin::CommandLine => "(command line)",
            Origin::Default => "(default)",
        };
        let line = format!("  {key:<22}{:<VALUE_WIDTH$}{note}", value_text(profile, key));
        out.push_str(line.trim_end());
        out.push('\n');
    }

    let mut checks = vec![ok(format!(
        "tones: mark {} Hz, space {} Hz",
        fmt_g(profile.mark_freq()),
        fmt_g(profile.space_freq())
    ))];
    checks.push(match profile.frequency_label() {
        Some(label) => ok(format!("frequency label: {label}")),
        None => ok("no frequency label (the logs will not say which frequency this is)"),
    });
    if let Some(text) = profile.frequency_warning() {
        checks.push(warning(text));
    }
    if profile.bandpass {
        checks.push(ok(format!("band-pass filter: on, {}", profile.bandpass_range())));
    }
    if !profile.strict_cr_lf {
        checks.push(ok("strict CR/LF: off (every CR or LF ends a line)"));
    }
    for text in inputs.warnings {
        checks.push(warning(text.clone()));
    }
    checks.push(source_check(profile, inputs.devices.as_ref()));
    if let Some(dir) = profile.log_dir.as_deref().filter(|s| !s.is_empty()) {
        checks.push(log_dir_check(dir));
    }
    if let Some(file) = profile.db_file.as_deref().filter(|s| !s.is_empty()) {
        checks.extend(db_check(file, profile.frequency_khz));
    }
    if profile.log_dir.as_deref().is_none_or(str::is_empty) && profile.db_file.as_deref().is_none_or(str::is_empty) {
        checks.push(ok("output: the console only (no text log, no database)"));
    }

    out.push_str("\nChecks:\n");
    let (mut problems, mut warnings) = (0, 0);
    for check in &checks {
        let label = match check.level {
            Level::Ok => "ok",
            Level::Warning => {
                warnings += 1;
                "warning"
            }
            Level::Problem => {
                problems += 1;
                "PROBLEM"
            }
        };
        // The text is wrapped to a hanging indent, and the label goes in the margin.
        let wrapped = crate::guide::wrap(&check.text, LABEL_WIDTH);
        out.push_str(&format!("  {label:<width$}{}", &wrapped[LABEL_WIDTH..], width = LABEL_WIDTH - 2));
        out.push('\n');
    }

    out.push('\n');
    let extra = if warnings > 0 { format!(" ({} warning{})", warnings, if warnings == 1 { "" } else { "s" }) } else { String::new() };
    if problems == 0 {
        out.push_str(&format!("Result: no problems found{extra}. Nothing was written or changed.\n"));
    } else {
        out.push_str(&format!(
            "Result: {problems} problem{} found{extra}. Fix {} before running.\n",
            if problems == 1 { "" } else { "s" },
            if problems == 1 { "it" } else { "them" }
        ));
    }
    Report { text: out, problems, warnings }
}

/// Whether the audio source can be used.
fn source_check(profile: &Profile, devices: Option<&Result<Vec<InputInfo>, String>>) -> Check {
    match profile.mode {
        Mode::File => {
            let path = profile.wav_file.as_deref().unwrap_or_default();
            match WavSource::open(path) {
                Ok(source) if source.is_resampled() => ok(format!(
                    "recording {path} can be read (resampling from {} Hz to {RATE} Hz)",
                    source.input_rate()
                )),
                Ok(_) => ok(format!("recording {path} can be read ({RATE} Hz)")),
                Err(error) => problem(error),
            }
        }
        Mode::Live => match devices {
            None => warning("the sound inputs were not looked up"),
            Some(Err(error)) => problem(error.clone()),
            Some(Ok(list)) if list.is_empty() => {
                problem(format!("no audio input devices were found {}", audio::AUDIO_HINT))
            }
            Some(Ok(list)) => {
                let names: Vec<String> = list.iter().map(|d| d.name.clone()).collect();
                let default = list.iter().position(|d| d.is_default);
                match audio::choose_device(&names, default, profile.device.as_ref()) {
                    Err(error) => problem(error),
                    Ok(index) => {
                        let chosen = &list[index];
                        let rate = profile.sample_rate as u32;
                        if chosen.usable && rate == RATE {
                            ok(format!("audio input: {index}: {} (can record at {rate} Hz)", chosen.name))
                        } else if chosen.usable {
                            ok(format!(
                                "audio input: {index}: {} (can record at {rate} Hz; resampling from {rate} Hz to {RATE} Hz)",
                                chosen.name
                            ))
                        } else {
                            problem(audio::cannot_record_message(
                                &format!("audio input {index}: {}", chosen.name),
                                rate,
                                &chosen.rates,
                            ))
                        }
                    }
                }
            }
        },
    }
}

fn log_dir_check(dir: &str) -> Check {
    let path = Path::new(dir);
    if path.is_file() {
        problem(format!("log_dir {dir} is a file, not a folder"))
    } else if path.is_dir() {
        ok(format!("log_dir {dir}: the folder exists"))
    } else {
        ok(format!("log_dir {dir}: the folder will be made when decoding starts"))
    }
}

/// What to say about the database file, and about the folder it will go in.
fn db_check(file: &str, label: Option<f64>) -> Vec<Check> {
    let path = Path::new(file);
    if path.is_dir() {
        return vec![problem(format!("db_file {file} is a folder, not a file"))];
    }
    if !path.exists() {
        let folder_is_file = path.parent().is_some_and(|p| !p.as_os_str().is_empty() && p.is_file());
        return vec![if folder_is_file {
            problem(format!("db_file {file}: its folder is a file"))
        } else {
            ok(format!("db_file {file}: a new database will be made"))
        }];
    }
    match runinfo::last_frequency(path) {
        Ok(last) => {
            let mut checks = vec![ok(format!(
                "db_file {file}: an existing database, {}",
                match last {
                    Some(f) => format!("last used for {}", describe_frequency(f)),
                    None => "no frequency recorded in it yet".to_string(),
                }
            ))];
            if let Some(text) = runinfo::mismatch_warning(path, last, label, &describe_frequency) {
                checks.push(warning(text));
            }
            checks
        }
        Err(rusqlite::Error::SqliteFailure(error, _)) if error.code == rusqlite::ErrorCode::NotADatabase => {
            vec![problem(format!("db_file {file} exists but is not a SQLite database"))]
        }
        Err(error) => vec![warning(format!("db_file {file}: could not read the database to check it ({error})"))],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runinfo::RunInfo;
    use crate::sqlitelog::SqliteLogSink;
    use crate::testutil::{vector_path, TempDir};
    use std::time::SystemTime;

    fn inputs<'a>(profile: &'a Profile) -> Inputs<'a> {
        Inputs { profile, source: Some(("p", "navtex.toml")), set_keys: &[], overridden: &[], warnings: &[], devices: None }
    }

    #[test]
    fn the_check_says_when_the_band_pass_filter_is_on_and_which_band_it_passes() {
        let off = report(&inputs(&Profile::default()));
        assert!(!off.text.contains("band-pass"), "{}", off.text);
        let on = report(&inputs(&Profile { bandpass: true, centre_freq: 1650.0, ..Profile::default() }));
        assert!(on.says("band-pass filter: on, 1450 to 1850 Hz (400 Hz wide, around centre_freq)"), "{}", on.text);
        assert_eq!(on.problems, 0);
        let row = on.text.lines().find(|l| l.trim_start().starts_with("bandpass")).expect("no bandpass row");
        assert!(row.contains("true"), "{row}");
    }

    fn input(name: &str, is_default: bool, usable: bool) -> InputInfo {
        InputInfo { name: name.to_string(), is_default, usable, rates: if usable { vec![44_100, 48_000] } else { vec![44_100, 96_000] } }
    }

    fn live(device: Option<Device>, list: Result<Vec<InputInfo>, String>) -> Report {
        let profile = Profile { device, ..Profile::default() };
        report(&Inputs { devices: Some(list), ..inputs(&profile) })
    }

    fn file_profile(wav: &str) -> Profile {
        Profile { mode: Mode::File, wav_file: Some(wav.to_string()), ..Profile::default() }
    }

    fn lines_with(report: &Report, label: &str) -> Vec<String> {
        report.text.lines().filter(|l| l.trim_start().starts_with(label)).map(str::to_string).collect()
    }

    // --- The settings table -----------------------------------------------------

    #[test]
    fn the_values_shown_are_the_ones_the_guide_gives_as_defaults() {
        let defaults = Profile::default();
        for doc in SETTING_DOCS {
            assert_eq!(value_text(&defaults, doc.key), (doc.default)(&defaults), "{}", doc.key);
        }
    }

    #[test]
    fn every_setting_is_shown_once_in_the_guides_order() {
        let profile = Profile::default();
        let text = report(&inputs(&profile)).text;
        let mut at = 0;
        for doc in SETTING_DOCS {
            let found = text.match_indices(&format!("\n  {} ", doc.key)).count();
            assert_eq!(found, 1, "{}", doc.key);
            let position = text.find(&format!("\n  {} ", doc.key)).unwrap();
            assert!(position >= at, "{} is out of order", doc.key);
            at = position;
        }
    }

    #[test]
    fn each_setting_says_where_its_value_came_from() {
        let profile = Profile { quiet: true, db_file: Some("a.db".into()), ..Profile::default() };
        let set = ["db_file".to_string(), "quiet".to_string()];
        let text = report(&Inputs { set_keys: &set, overridden: &["quiet", "frequency"], ..inputs(&profile) }).text;
        let row = |key: &str| text.lines().find(|l| l.trim_start().starts_with(key)).unwrap().to_string();
        assert!(row("db_file").ends_with("\"a.db\""), "{}", row("db_file"));
        assert!(row("quiet").ends_with("(command line)"), "a command-line value wins over the file: {}", row("quiet"));
        assert!(row("frequency").ends_with("(command line)"));
        assert!(row("loop_gain").ends_with("(default)"));
        assert!(row("mode").ends_with("(default)"));
    }

    #[test]
    fn the_report_is_plain_ascii_that_fits_a_narrow_console() {
        let long = "x".repeat(150);
        let profile = Profile { log_dir: Some(long.clone()), db_file: Some(format!("{long}.db")), ..file_profile(&long) };
        let text = report(&inputs(&profile)).text;
        for line in text.lines() {
            assert_eq!(line, line.trim_end(), "trailing space: {line}");
            // The settings file line holds the full path of the folder the program was
            // started in, so it is as wide, and as ASCII, as that folder; the setting
            // rows hold paths from the profile. Neither can be wrapped.
            let a_path = line.starts_with("Settings file:")
                || line.starts_with("  log_dir")
                || line.starts_with("  db_file")
                || line.starts_with("  wav_file");
            if !a_path {
                assert!(line.is_ascii(), "{line}");
                assert!(line.len() <= crate::guide::WIDTH || !line.trim_start().contains(' '), "{} columns: {line}", line.len());
            }
        }
    }

    #[test]
    fn a_profile_that_came_from_no_file_says_so() {
        let profile = file_profile("x.wav");
        let text = report(&Inputs { source: None, ..inputs(&profile) }).text;
        assert!(text.starts_with("Settings file: none used"), "{text}");
        assert!(!text.contains("Profile:"));
    }

    // --- The sound input --------------------------------------------------------

    #[test]
    fn the_input_a_live_profile_would_use_is_named() {
        let list = || Ok(vec![input("Built-in Mic", true, true), input("USB Audio CODEC", false, true)]);
        let by_default = live(None, list());
        assert_eq!(by_default.problems, 0, "{}", by_default.text);
        assert!(by_default.says("audio input: 0: Built-in Mic"), "{}", by_default.text);
        let by_name = live(Some(Device::Name("usb".into())), list());
        assert!(by_name.says("audio input: 1: USB Audio CODEC"), "{}", by_name.text);
        let by_number = live(Some(Device::Index(1)), list());
        assert!(by_number.says("audio input: 1: USB Audio CODEC"), "{}", by_number.text);
    }

    #[test]
    fn a_sound_input_at_another_rate_is_checked_at_that_rate_and_the_conversion_is_stated() {
        let at = |rate: i64, usable: bool| {
            let profile = Profile { sample_rate: rate, ..Profile::default() };
            report(&Inputs { devices: Some(Ok(vec![input("Mic", true, usable)])), ..inputs(&profile) })
        };
        let ok = at(44_100, true);
        assert_eq!(ok.problems, 0, "{}", ok.text);
        assert!(ok.says("audio input: 0: Mic (can record at 44100 Hz; resampling from 44100 Hz to 48000 Hz)"), "{}", ok.text);
        let plain = at(48_000, true);
        assert!(plain.says("audio input: 0: Mic (can record at 48000 Hz)") && !plain.says("resampling"), "{}", plain.text);
        let refused = at(44_100, false);
        assert_eq!(refused.problems, 1);
        assert!(refused.says("audio input 0: Mic cannot record at 44100 Hz; it can record at"), "{}", refused.text);
    }

    #[test]
    fn an_input_that_cannot_be_used_is_a_problem_with_a_reason() {
        let no_rate = live(None, Ok(vec![input("Mic", true, false)]));
        assert_eq!(no_rate.problems, 1);
        assert!(no_rate.says("cannot record at 48000 Hz") && no_rate.says("--guide audio"), "{}", no_rate.text);
        // It says what would work.
        assert!(no_rate.says("it can record at 44100, 96000 Hz. Set sample_rate to one of these"), "{}", no_rate.text);

        let none_found = live(None, Ok(vec![InputInfo { name: "Mic".into(), is_default: true, usable: false, rates: Vec::new() }]));
        assert_eq!(none_found.problems, 1);
        assert!(none_found.says("none of the usual sample rates were found"), "{}", none_found.text);

        let wrong = live(Some(Device::Name("nothing".into())), Ok(vec![input("Mic", true, true)]));
        assert_eq!(wrong.problems, 1);
        assert!(wrong.says("no audio input device has"), "{}", wrong.text);

        let several = live(Some(Device::Name("usb".into())), Ok(vec![input("USB A", false, true), input("USB B", false, true)]));
        assert_eq!(several.problems, 1);
        assert!(several.says("matches more than one audio input device"), "{}", several.text);

        let none_at_all = live(None, Ok(Vec::new()));
        assert_eq!(none_at_all.problems, 1);
        assert!(none_at_all.says("no audio input devices were found"), "{}", none_at_all.text);

        let no_default = live(None, Ok(vec![input("Mic", false, true)]));
        assert_eq!(no_default.problems, 1);
        assert!(no_default.says("no default audio input device"), "{}", no_default.text);

        // The real error already ends with the pointer to the audio topic: it is not said twice.
        let hinted = live(None, Err(format!("cannot list the audio input devices: no sound system {}", audio::AUDIO_HINT)));
        assert_eq!(hinted.problems, 1);
        assert_eq!(hinted.text.matches("--guide audio").count(), 1, "{}", hinted.text);

        let broken = live(None, Err("cannot list the audio input devices: no sound system".into()));
        assert_eq!(broken.problems, 1);
        assert!(broken.says("cannot list the audio input devices: no sound system"), "{}", broken.text);
    }

    // --- A recording ------------------------------------------------------------

    #[test]
    fn a_recording_is_checked_for_real() {
        let good = report(&inputs(&file_profile(&vector_path("scen_two_messages", "input.wav"))));
        assert_eq!(good.problems, 0, "{}", good.text);
        assert!(good.says("can be read (48000 Hz)"), "{}", good.text);

        let missing = report(&inputs(&file_profile("no-such-recording.wav")));
        assert_eq!(missing.problems, 1);
        assert!(missing.says("cannot open no-such-recording.wav"), "{}", missing.text);

        let dir = TempDir::new();
        let not_wav = dir.path().join("text.wav");
        std::fs::write(&not_wav, "this is not a recording").unwrap();
        let bad = report(&inputs(&file_profile(not_wav.to_str().unwrap())));
        assert_eq!(bad.problems, 1);
        assert!(bad.says("not a readable WAV file"), "{}", bad.text);
    }

    // --- The logs ---------------------------------------------------------------

    #[test]
    fn the_log_folder_is_described_by_what_is_there() {
        let dir = TempDir::new();
        let folder = dir.path().join("logs");
        let file = dir.path().join("a-file");
        std::fs::write(&file, "x").unwrap();
        let check = |path: &std::path::Path| {
            let profile = Profile { log_dir: Some(path.to_str().unwrap().to_string()), ..Profile::default() };
            report(&Inputs { devices: Some(Ok(vec![input("Mic", true, true)])), ..inputs(&profile) })
        };
        assert!(check(&folder).says("the folder will be made"), "{}", check(&folder).text);
        std::fs::create_dir(&folder).unwrap();
        assert!(check(&folder).says("the folder exists"));
        let bad = check(&file);
        assert_eq!(bad.problems, 1);
        assert!(bad.says("is a file, not a folder"), "{}", bad.text);
        assert!(!check(&folder).says("the console only"));
    }

    fn db_report(db: &std::path::Path, label: Option<f64>) -> Report {
        let profile = Profile { db_file: Some(db.to_str().unwrap().to_string()), frequency_khz: label, ..Profile::default() };
        report(&Inputs { devices: Some(Ok(vec![input("Mic", true, true)])), ..inputs(&profile) })
    }

    fn database_used_for(db: &std::path::Path, label: Option<f64>) {
        let sink = SqliteLogSink::create(db).unwrap();
        drop(sink);
        let run = RunInfo { started: SystemTime::now(), frequency_khz: label, centre_freq_hz: 1700.0, tones_inverted: false, bandpass: false, input_rate_hz: 48_000, strict_cr_lf: false };
        runinfo::record_run(db, &run, &describe_frequency).unwrap();
    }

    #[test]
    fn the_database_is_described_and_a_frequency_mismatch_is_flagged_as_a_real_run_would() {
        let dir = TempDir::new();
        let db = dir.path().join("navtex.db");
        let new = db_report(&db, Some(518.0));
        assert!(new.says("a new database will be made"), "{}", new.text);
        assert!(!db.exists(), "checking must not make the database");

        database_used_for(&db, Some(490.0));
        let same = db_report(&db, Some(490.0));
        assert_eq!(same.warnings, 0, "{}", same.text);
        assert!(same.says("an existing database, last used for 490 kHz"), "{}", same.text);

        let different = db_report(&db, Some(518.0));
        assert_eq!((different.problems, different.warnings), (0, 1), "{}", different.text);
        let expected = runinfo::mismatch_warning(&db, Some(490.0), Some(518.0), &describe_frequency).unwrap();
        let flat = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat(&different.text).contains(&flat(&expected)), "{}", different.text);

        let unlabelled = db_report(&db, None);
        assert_eq!(unlabelled.warnings, 1, "{}", unlabelled.text);
        assert!(flat(&unlabelled.text).contains("has no frequency label"), "{}", unlabelled.text);
    }

    #[test]
    fn a_database_that_was_never_labelled_is_not_a_mismatch() {
        let dir = TempDir::new();
        let db = dir.path().join("old.db");
        database_used_for(&db, None);
        let first_label = db_report(&db, Some(518.0));
        assert_eq!(first_label.warnings, 0, "{}", first_label.text);
        assert!(first_label.says("no frequency recorded in it yet"), "{}", first_label.text);
    }

    #[test]
    fn a_database_without_the_run_table_is_an_old_one_and_is_fine() {
        let dir = TempDir::new();
        let db = dir.path().join("old.db");
        drop(SqliteLogSink::create(&db).unwrap());
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch("DROP TABLE IF EXISTS run_info;").unwrap();
        drop(conn);
        let result = db_report(&db, Some(518.0));
        assert_eq!((result.problems, result.warnings), (0, 0), "{}", result.text);
    }

    #[test]
    fn something_that_is_not_a_database_is_a_problem() {
        let dir = TempDir::new();
        let not_db = dir.path().join("notes.db");
        std::fs::write(&not_db, "a page of notes that is certainly longer than a SQLite header would be, to be sure").unwrap();
        let result = db_report(&not_db, None);
        assert_eq!(result.problems, 1, "{}", result.text);
        assert!(result.says("is not a SQLite database"), "{}", result.text);

        let folder = db_report(dir.path(), None);
        assert_eq!(folder.problems, 1);
        assert!(folder.says("is a folder, not a file"), "{}", folder.text);
    }

    #[test]
    fn checking_a_database_changes_nothing() {
        let dir = TempDir::new();
        let db = dir.path().join("navtex.db");
        database_used_for(&db, Some(490.0));
        let snapshot = || {
            let mut entries: Vec<(String, u64, std::time::SystemTime)> = std::fs::read_dir(dir.path())
                .unwrap()
                .map(|e| e.unwrap())
                .map(|e| (e.file_name().to_string_lossy().to_string(), e.metadata().unwrap().len(), e.metadata().unwrap().modified().unwrap()))
                .collect();
            entries.sort();
            entries
        };
        let before = snapshot();
        let _ = db_report(&db, Some(518.0));
        let _ = db_report(&db, None);
        assert_eq!(snapshot(), before);
    }

    #[test]
    fn a_database_that_is_in_use_is_read_without_disturbing_it() {
        let dir = TempDir::new();
        let db = dir.path().join("navtex.db");
        // A running program: its connection stays open, so the -wal and -shm files exist.
        let running = SqliteLogSink::create(&db).unwrap();
        let run = RunInfo { started: SystemTime::now(), frequency_khz: Some(490.0), centre_freq_hz: 1700.0, tones_inverted: false, bandpass: false, input_rate_hz: 48_000, strict_cr_lf: false };
        runinfo::record_run(&db, &run, &describe_frequency).unwrap();
        let names = || {
            let mut names: Vec<String> =
                std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
            names.sort();
            names
        };
        let before = names();
        assert!(before.iter().any(|n| n.ends_with("-wal")), "the test needs a database in use: {before:?}");
        let result = db_report(&db, Some(490.0));
        assert!(result.says("an existing database, last used for 490 kHz"), "{}", result.text);
        assert_eq!(names(), before);
        drop(running);
    }

    // --- The result -------------------------------------------------------------

    #[test]
    fn the_result_line_counts_problems_and_warnings() {
        let good = report(&inputs(&file_profile(&vector_path("scen_two_messages", "input.wav"))));
        assert!(good.text.ends_with("Result: no problems found. Nothing was written or changed.\n"), "{}", good.text);

        let warned = report(&Inputs { warnings: &["one".to_string(), "two".to_string()], ..inputs(&file_profile(&vector_path("scen_two_messages", "input.wav"))) });
        assert_eq!((warned.problems, warned.warnings), (0, 2));
        assert!(warned.says("Result: no problems found (2 warnings)."), "{}", warned.text);

        let one = report(&inputs(&file_profile("missing.wav")));
        assert!(one.says("Result: 1 problem found. Fix it before running."), "{}", one.text);

        let profile = Profile { log_dir: Some(vector_path("scen_two_messages", "input.wav")), ..file_profile("missing.wav") };
        let two = report(&inputs(&profile));
        assert!(two.says("Result: 2 problems found. Fix them before running."), "{}", two.text);
    }

    #[test]
    fn warnings_from_loading_and_an_unlisted_frequency_are_both_shown() {
        let profile = Profile { frequency_khz: Some(999.0), ..file_profile(&vector_path("scen_two_messages", "input.wav")) };
        let result = report(&Inputs { warnings: &["[p] 'engine' is ignored: for testing".to_string()], ..inputs(&profile) });
        assert_eq!(result.warnings, 2, "{}", result.text);
        assert!(result.says("not one of the known NAVTEX frequencies"), "{}", result.text);
        assert!(result.says("'engine' is ignored"), "{}", result.text);
        assert_eq!(lines_with(&result, "warning").len(), 2);
    }
}
