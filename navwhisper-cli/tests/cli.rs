//! Tests of the finished program: they run the real `navwhisper` executable.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const CLIP: &str = "scen_two_messages";

/// The first line of a run's console output: the program and its version.
fn banner() -> String {
    format!("NavWhisper {}\n", env!("CARGO_PKG_VERSION"))
}

/// Runs the program. Most tests compare the decoded text with the Python
/// decoder's, so a decode of a recording is run with the quality gate off
/// (the gate has tests of its own) unless the test sets it.
fn run_cli(args: &[&str]) -> Output {
    run_cli_as_given(&gate_off(args))
}

/// The arguments with the quality gate turned off, unless they set it.
fn gate_off<'a>(args: &[&'a str]) -> Vec<&'a str> {
    let mut args = args.to_vec();
    if args.contains(&"--wav") && args.len() > 1 && !args.contains(&"--min-quality") && !args.contains(&"--guide") {
        args.extend(["--min-quality", "0"]);
    }
    args
}

/// Runs the program with exactly these arguments.
fn run_cli_as_given(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_navwhisper")).args(args).output().expect("cannot run navwhisper")
}

fn vectors() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../test-vectors")
}

/// The text the Python program printed for a set: the characters of the
/// `W,<codepoint>` rows of `lines.csv`.
fn python_text(set: &str) -> String {
    std::fs::read_to_string(vectors().join(set).join("lines.csv"))
        .expect("cannot read lines.csv")
        .lines()
        .filter_map(|row| row.strip_prefix("W,"))
        .map(|code| char::from_u32(code.parse().unwrap()).unwrap())
        .collect()
}

/// The console line that says strict CR/LF is off (it is not shown when on).
const OFF_LINE: &str = "Strict CR/LF: off (every CR or LF ends a line)\n";

/// What strict CR/LF handling does to a text: a run of CR and LF characters
/// that does not contain both a CR and an LF becomes one space per character.
fn strict_text(text: &str) -> String {
    let mut out = String::new();
    let mut run = String::new();
    for ch in text.chars().chain(std::iter::once('x')) {
        if ch == '\r' || ch == '\n' {
            run.push(ch);
            continue;
        }
        if run.contains('\r') && run.contains('\n') {
            out.push_str(&run);
        } else {
            out.extend(run.chars().map(|_| ' '));
        }
        run.clear();
        out.push(ch);
    }
    out.pop();
    out
}

/// What the program printed, without the version line it starts with
/// (`the_version_is_the_first_line_printed` checks that line).
fn stdout(output: &Output) -> String {
    let text = String::from_utf8(output.stdout.clone()).expect("the output is not UTF-8");
    text.strip_prefix(banner().as_str()).map(str::to_string).unwrap_or(text)
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A folder in the temporary area, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("navwhisper-cli-it-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn decoding_a_recording_prints_what_the_python_program_prints() {
    for set in ["real_clip1", "real_clip2", "scen_two_messages", "synth_snr10_seed1"] {
        let path = vectors().join(set).join("input.wav");
        let path = path.to_str().unwrap();
        // As it is by default, strict CR/LF handling is on: the Python text
        // with each lone CR or LF made a space.
        let output = run_cli(&["--wav", path, "--no-idle-test"]);
        assert!(output.status.success(), "{set}: {}", stderr(&output));
        assert_eq!(stderr(&output), "", "{set}: nothing should go to stderr");
        let want = format!("Decoding file: {path}\n{}", strict_text(&python_text(set)));
        assert_eq!(stdout(&output), want, "{set}");
        // With it off, it is exactly what the Python program printed.
        let output = run_cli(&["--wav", path, "--no-idle-test", "--no-strict-cr-lf"]);
        assert!(output.status.success(), "{set}: {}", stderr(&output));
        assert_eq!(stderr(&output), "", "{set}: nothing should go to stderr");
        let want = format!("{OFF_LINE}Decoding file: {path}\n{}", python_text(set));
        assert_eq!(stdout(&output), want, "{set}");
    }
}

#[test]
fn the_strict_text_rule_of_the_tests_is_what_it_says() {
    assert_eq!(strict_text("A\rB\nC\r\nD\n\rE\r\r\rF\n\n"), "A B C\r\nD\n\rE   F  ");
    assert_eq!(strict_text("NNNN\r\n\n"), "NNNN\r\n\n");
    assert_eq!(strict_text(""), "");
}

fn wav(set: &str) -> String {
    vectors().join(set).join("input.wav").to_str().unwrap().to_string()
}

/// Writes a settings file into `dir`. `body` is the text of the profile `[p]`.
/// (Paths in the body must be TOML literal strings, in single quotes, so
/// that the backslashes of Windows paths are left alone.)
fn write_config(dir: &TempDir, body: &str) -> String {
    let path = dir.0.join("navtex.toml");
    std::fs::write(&path, format!("[p]\n{body}min_quality = 0\n")).unwrap();
    path.to_str().unwrap().to_string()
}

fn literal(path: &Path) -> String {
    format!("'{}'", path.to_str().unwrap())
}

#[test]
fn help_succeeds_and_describes_the_options() {
    for flag in ["-h", "--help"] {
        let output = run_cli(&[flag]);
        assert!(output.status.success());
        let text = stdout(&output);
        for want in [
            "Usage: navwhisper", "--wav <FILE>", "--config <PATH>", "--quiet", "--no-quiet", "--bandpass", "--no-bandpass", "--strict-cr-lf", "--no-strict-cr-lf", "--frequency <KHZ>", "--guide", "--list-devices", "--level",
            "Exit status", "Ctrl+C",
        ] {
            assert!(text.contains(want), "{flag}: missing {want:?} in\n{text}");
        }
    }
}

#[test]
fn a_mistake_on_the_command_line_exits_with_2() {
    for args in [vec![], vec!["a", "b"], vec!["--bogus"], vec!["--wav"], vec!["-q", "--no-quiet", "--wav", "x.wav"]] {
        let output = run_cli(&args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert_eq!(stdout(&output), "", "{args:?}");
        assert!(stderr(&output).contains("error:"), "{args:?}: {}", stderr(&output));
    }
    let output = run_cli(&[]);
    assert!(stderr(&output).contains("give a profile name, or --wav FILE"), "{}", stderr(&output));
}

#[test]
fn a_profile_can_decode_a_file_and_write_both_logs() {
    let dir = TempDir::new("logs");
    let logs = dir.0.join("logs");
    let db = dir.0.join("log.db");
    let config = write_config(
        &dir,
        &format!("mode = 'file'\nwav_file = '{}'\nlog_dir = {}\ndb_file = {}\nstrict_cr_lf = false\nidle_test = false\n", wav(CLIP), literal(&logs), literal(&db)),
    );
    let output = run_cli(&["p", "--config", &config]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stderr(&output), "");

    // The status lines, then the text.
    let out = stdout(&output);
    let mut lines = out.splitn(5, '\n');
    assert_eq!(format!("{}\n", lines.next().unwrap()), OFF_LINE);
    assert_eq!(lines.next().unwrap(), format!("Decoding file: {}", wav(CLIP)));
    let log_line = lines.next().unwrap();
    assert!(log_line.starts_with(&format!("Logging decoded text to: {}", logs.display())), "{log_line}");
    assert!(log_line.ends_with("Z.txt"), "{log_line}");
    assert_eq!(lines.next().unwrap(), format!("Logging decoded lines to database: {}", db.display()));
    assert_eq!(lines.next().unwrap(), python_text(CLIP));

    // The text log: every line starts with a [date time quality] prefix, and
    // once the prefixes are taken off the text is what Python printed.
    let mut names: Vec<_> = std::fs::read_dir(&logs).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(names.len(), 1);
    let log = std::fs::read_to_string(names.remove(0)).unwrap();
    let body = log.splitn(7, '\n').nth(6).expect("the 6-line header");
    let (text, qualities) = strip_prefixes(body);
    assert_eq!(text, python_text(CLIP));

    // The database: strength and text of each line as Python stored them.
    let conn = rusqlite::Connection::open(&db).unwrap();
    let mut statement = conn.prepare("SELECT signal_strength, text_output FROM navtex_log ORDER BY id").unwrap();
    let rows: Vec<(i64, String)> =
        statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect();
    let want: Vec<(i64, String)> = std::fs::read_to_string(vectors().join(CLIP).join("dblog.tsv"))
        .unwrap()
        .lines()
        .map(|row| {
            let f: Vec<&str> = row.split('\t').collect();
            (f[2].parse().unwrap(), f[3].replace("\\t", "\t").replace("\\\\", "\\"))
        })
        .collect();
    assert_eq!(rows, want);
    assert_eq!(qualities, rows.iter().map(|r| r.0).collect::<Vec<_>>(), "text-log and database readings agree");
}

/// Splits the body of a text log into the decoded text and the quality number
/// of each non-empty line's `[YYYYMMDD HH:MM:SS QQ] ` prefix.
fn strip_prefixes(body: &str) -> (String, Vec<i64>) {
    let chars: Vec<char> = body.chars().collect();
    let (mut text, mut qualities) = (String::new(), Vec::new());
    let (mut i, mut line_start) = (0, true);
    while i < chars.len() {
        if line_start && chars[i] == '[' && i + 23 <= chars.len() {
            let prefix: String = chars[i..i + 23].iter().collect();
            if prefix.as_bytes()[9] == b' ' && prefix.ends_with("] ") {
                // The database leaves out lines with no text, the text log does not.
                if !matches!(chars.get(i + 23), Some('\r' | '\n') | None) {
                    qualities.push(prefix[19..21].parse().unwrap());
                }
                i += 23;
                line_start = false;
                continue;
            }
        }
        text.push(chars[i]);
        line_start = chars[i] == '\r' || chars[i] == '\n';
        i += 1;
    }
    (text, qualities)
}

#[test]
fn quiet_prints_nothing_and_no_quiet_overrides_the_profile() {
    let dir = TempDir::new("quiet");
    let db = dir.0.join("q.db");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\ndb_file = {}\nquiet = true\nidle_test = false\n", wav(CLIP), literal(&db)));
    let output = run_cli(&["p", "--config", &config]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!((stdout(&output).as_str(), stderr(&output).as_str()), ("", ""));
    let rows: i64 = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM navtex_log", [], |r| r.get(0))
        .unwrap();
    assert!(rows > 5, "the database should still be filled: {rows}");

    let output = run_cli(&["p", "--config", &config, "--no-quiet"]);
    assert!(output.status.success());
    assert!(stdout(&output).starts_with("Decoding file: "));
    assert!(stdout(&output).ends_with(&strict_text(&python_text(CLIP))));
}

#[test]
fn quiet_without_a_log_is_refused() {
    let output = run_cli(&["--wav", &wav(CLIP), "-q"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("quiet = true needs log_dir or db_file"), "{}", stderr(&output));
}

#[test]
fn bandpass_decodes_a_recording_and_says_which_band_it_passes() {
    let output = run_cli(&["--wav", &wav(CLIP), "--bandpass"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.starts_with("Band-pass filter: 1500 to 1900 Hz (400 Hz wide, around centre_freq)\nDecoding file: "), "{text}");
    assert!(flat(&text).contains("ZCZC BD94") && flat(&text).contains("ZCZC EE05"), "both messages should still be read: {text}");
    let plain = run_cli(&["--wav", &wav(CLIP)]);
    assert!(!stdout(&plain).contains("Band-pass"), "{}", stdout(&plain));
}

#[test]
fn the_filter_is_applied_to_the_audio_when_it_is_on() {
    // A recording with noise between its messages decodes differently once
    // the filter is on, so the filter really is in the path.
    let strip = |output: &Output| stdout(output).lines().filter(|l| !l.starts_with("Band-pass filter: ")).collect::<Vec<_>>().join("\n");
    let off = run_cli(&["--wav", &wav("scen_idle_gap")]);
    let on = run_cli(&["--wav", &wav("scen_idle_gap"), "--bandpass"]);
    assert!(off.status.success() && on.status.success());
    assert_ne!(strip(&off), strip(&on));
    assert!(strip(&on).contains("OFFSHORE FORECAST AREA BUOY"), "{}", strip(&on));
    // And the same without the option is exactly the same as before the filter existed.
    assert_eq!(strip(&off), strip(&run_cli(&["--wav", &wav("scen_idle_gap"), "--no-bandpass"])));
}

/// The `bandpass` value of every `run_info` row of a database, oldest first.
fn bandpass_rows(db: &Path) -> Vec<i64> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut statement = conn.prepare("SELECT bandpass FROM run_info ORDER BY id").unwrap();
    statement.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
}

/// The `strict_cr_lf` value of every `run_info` row of a database, oldest first.
fn strict_rows(db: &Path) -> Vec<i64> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut statement = conn.prepare("SELECT strict_cr_lf FROM run_info ORDER BY id").unwrap();
    statement.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
}

/// The `input_rate_hz` of every run in the database, oldest first.
fn rate_rows(db: &Path) -> Vec<Option<i64>> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut statement = conn.prepare("SELECT input_rate_hz FROM run_info ORDER BY id").unwrap();
    statement.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
}

/// The text of the one log file in a folder.
fn only_log(dir: &Path) -> String {
    let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(files.len(), 1, "{files:?}");
    std::fs::read_to_string(files.pop().unwrap()).unwrap()
}

#[test]
fn a_run_records_whether_the_filter_was_on_in_the_database_and_the_text_log() {
    let dir = TempDir::new("bp-record");
    let db = dir.0.join("r.db");
    let logs_off = dir.0.join("logs_off");
    let logs_on = dir.0.join("logs_on");
    let logs_again = dir.0.join("logs_again");
    let body = |logs: &Path, extra: &str| {
        format!("mode = 'file'\nwav_file = '{}'\ndb_file = {}\nlog_dir = {}\nquiet = true\nfrequency = 518\n{extra}", wav(CLIP), literal(&db), literal(logs))
    };
    let off = write_config(&dir, &body(&logs_off, ""));
    assert!(run_cli(&["p", "--config", &off]).status.success());
    let on = write_config(&dir, &body(&logs_on, "bandpass = true\ncentre_freq = 1650\n"));
    let output = run_cli(&["p", "--config", &on]);
    assert!(output.status.success(), "{}", stderr(&output));
    let off_again = write_config(&dir, &body(&logs_again, "bandpass = true\n"));
    assert!(run_cli(&["p", "--config", &off_again, "--no-bandpass"]).status.success());

    assert_eq!(bandpass_rows(&db), [0, 1, 0]);
    let off_log = only_log(&logs_off);
    assert!(!off_log.contains("Band-pass"), "{off_log}");
    let on_log = only_log(&logs_on);
    assert!(on_log.contains("# Frequency: 518 kHz\n# Band-pass filter: 1450 to 1850 Hz\n# Strict CR/LF: on\n#\n"), "{on_log}");
    assert!(only_log(&logs_again).contains("# Frequency: 518 kHz\n# Strict CR/LF: on\n#\n"));
}

#[test]
fn a_run_records_whether_strict_cr_lf_was_on_in_the_database_and_the_text_log() {
    let dir = TempDir::new("strict-record");
    let db = dir.0.join("r.db");
    let logs_off = dir.0.join("logs_off");
    let logs_default = dir.0.join("logs_default");
    let logs_again = dir.0.join("logs_again");
    let body = |logs: &Path, extra: &str| {
        format!("mode = 'file'\nwav_file = '{}'\ndb_file = {}\nlog_dir = {}\nquiet = true\nfrequency = 518\n{extra}", wav(CLIP), literal(&db), literal(logs))
    };
    let off = write_config(&dir, &body(&logs_off, "strict_cr_lf = false\n"));
    assert!(run_cli(&["p", "--config", &off]).status.success());
    // Nothing said about it: the default, which is on.
    let default = write_config(&dir, &body(&logs_default, "bandpass = true\ncentre_freq = 1650\n"));
    let output = run_cli(&["p", "--config", &default]);
    assert!(output.status.success(), "{}", stderr(&output));
    let again = write_config(&dir, &body(&logs_again, "strict_cr_lf = true\n"));
    assert!(run_cli(&["p", "--config", &again, "--no-strict-cr-lf"]).status.success());

    assert_eq!(strict_rows(&db), [0, 1, 0]);
    assert_eq!(bandpass_rows(&db), [0, 1, 0], "the two columns are independent");
    // The header always says which it was.
    assert!(only_log(&logs_off).contains("# Frequency: 518 kHz\n# Strict CR/LF: off\n#\n"));
    let on_log = only_log(&logs_default);
    assert!(on_log.contains("# Frequency: 518 kHz\n# Band-pass filter: 1450 to 1850 Hz\n# Strict CR/LF: on\n#\n"), "{on_log}");
    assert!(only_log(&logs_again).contains("# Frequency: 518 kHz\n# Strict CR/LF: off\n#\n"));
}

#[test]
fn by_default_a_lone_cr_is_a_space_in_the_console_the_log_and_the_database() {
    let dir = TempDir::new("strict-text");
    let db = dir.0.join("r.db");
    let logs = dir.0.join("logs");
    let config = write_config(
        &dir,
        &format!("mode = 'file'\nwav_file = '{}'\ndb_file = {}\nlog_dir = {}\nquiet = true\n", wav(CLIP), literal(&db), literal(&logs)),
    );
    assert!(run_cli(&["p", "--config", &config]).status.success());
    // The line that a lone CR used to split is one line in both outputs.
    let log = only_log(&logs);
    assert!(log.contains("] U LIT DEPTH REPORTED REPORTED=\r\n"), "{log:?}");
    let conn = rusqlite::Connection::open(&db).unwrap();
    let text: String =
        conn.query_row("SELECT text_output FROM navtex_log WHERE text_output LIKE 'U LIT DEPTH%'", [], |r| r.get(0)).unwrap();
    assert_eq!(text, "U LIT DEPTH REPORTED REPORTED=");

    // And off, the two halves are separate lines again.
    let off_logs = dir.0.join("off_logs");
    let off_db = dir.0.join("off.db");
    let off = write_config(
        &dir,
        &format!("mode = 'file'\nwav_file = '{}'\ndb_file = {}\nlog_dir = {}\nquiet = true\nstrict_cr_lf = false\n", wav(CLIP), literal(&off_db), literal(&off_logs)),
    );
    assert!(run_cli(&["p", "--config", &off]).status.success());
    let log = only_log(&off_logs);
    assert!(log.contains("] U\r\n") || log.contains("] U\r"), "{log:?}");
    let conn = rusqlite::Connection::open(&off_db).unwrap();
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM navtex_log WHERE text_output = 'U'", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
}

#[test]
fn strict_cr_lf_is_on_by_default_and_says_nothing_about_it_unless_it_is_off() {
    let default = run_cli(&["--wav", &wav(CLIP)]);
    assert!(default.status.success(), "{}", stderr(&default));
    let text = stdout(&default);
    assert!(text.starts_with("Decoding file: "), "{text}");
    assert!(!text.contains("Strict"), "{text}");
    assert!(text.contains("\nU LIT DEPTH REPORTED REPORTED=\r\n"), "the lone CR should be a space: {text:?}");
    assert!(flat(&text).contains("ZCZC BD94") && flat(&text).contains("ZCZC EE05"), "{text}");
    // The option that asks for the default changes nothing.
    assert_eq!(stdout(&run_cli(&["--wav", &wav(CLIP), "--strict-cr-lf"])), text);
    // Off, the lone CR ends the line, as before, and the console says so.
    let off = run_cli(&["--wav", &wav(CLIP), "--no-strict-cr-lf"]);
    assert!(off.status.success(), "{}", stderr(&off));
    let off = stdout(&off);
    assert!(off.starts_with(&format!("{OFF_LINE}Decoding file: ")), "{off:?}");
    assert!(off.contains("\nU\rLIT DEPTH REPORTED REPORTED=\r\n"), "{off:?}");
}

#[test]
fn strict_cr_lf_changes_nothing_in_a_recording_with_only_proper_line_endings() {
    let on = stdout(&run_cli(&["--wav", &wav("synth_clean_seed2")]));
    let off = run_cli(&["--wav", &wav("synth_clean_seed2"), "--no-strict-cr-lf"]);
    let off = stdout(&off);
    let off = off.strip_prefix(OFF_LINE).unwrap_or_else(|| panic!("no off line: {off:?}"));
    assert_eq!(on, off);
}

#[test]
fn the_profile_and_the_command_line_choose_strict_cr_lf_and_the_two_options_cannot_be_combined() {
    let dir = TempDir::new("strict-override");
    let off_config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\nstrict_cr_lf = false\n", wav(CLIP)));
    let off = run_cli(&["p", "--config", &off_config]);
    assert!(stdout(&off).starts_with(OFF_LINE), "{}", stdout(&off));
    // --strict-cr-lf overrides the profile.
    let on = run_cli(&["p", "--config", &off_config, "--strict-cr-lf"]);
    assert!(on.status.success(), "{}", stderr(&on));
    assert!(!stdout(&on).contains("Strict"), "{}", stdout(&on));
    assert_eq!(stdout(&on), stdout(&run_cli(&["--wav", &wav(CLIP)])));
    // --no-strict-cr-lf overrides a profile that leaves it on.
    let on_config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\nstrict_cr_lf = true\n", wav(CLIP)));
    let off_again = run_cli(&["p", "--config", &on_config, "--no-strict-cr-lf"]);
    assert!(stdout(&off_again).starts_with(OFF_LINE), "{}", stdout(&off_again));

    let check = run_cli(&["p", "--config", &on_config, "--check-config", "--no-strict-cr-lf"]);
    let text = stdout(&check);
    let row = text.lines().find(|l| l.trim_start().starts_with("strict_cr_lf")).unwrap().to_string();
    assert!(row.contains("false") && row.ends_with("(command line)"), "{row}");
    assert!(flat(&text).contains("strict CR/LF: off"), "{text}");

    let both = run_cli(&["p", "--config", &on_config, "--strict-cr-lf", "--no-strict-cr-lf"]);
    assert_eq!(both.status.code(), Some(2));
    assert!(stderr(&both).contains("--strict-cr-lf") && stderr(&both).contains("--no-strict-cr-lf"), "{}", stderr(&both));
}

#[test]
fn the_check_shows_the_strict_cr_lf_setting_and_remarks_on_it_only_when_it_is_off() {
    let dir = TempDir::new("strict-check");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\nstrict_cr_lf = false\n", wav(CLIP)));
    let output = run_cli(&["p", "--config", &config, "--check-config"]);
    assert_eq!(output.status.code(), Some(0), "{}", stdout(&output));
    let text = stdout(&output);
    let row = text.lines().find(|l| l.trim_start().starts_with("strict_cr_lf")).unwrap().to_string();
    assert!(row.contains("false") && !row.contains("("), "set in the file, so no note: {row}");
    assert!(flat(&text).contains("strict CR/LF: off (every CR or LF ends a line)"), "{text}");
    let default = run_cli(&["--wav", &wav(CLIP), "--check-config"]);
    let row = stdout(&default).lines().find(|l| l.trim_start().starts_with("strict_cr_lf")).unwrap().to_string();
    assert!(row.contains("true") && row.ends_with("(default)"), "{row}");
    assert!(!flat(&stdout(&default)).contains("strict CR/LF"), "{}", stdout(&default));
}

#[test]
fn a_strict_cr_lf_value_that_is_not_true_or_false_is_refused() {
    let dir = TempDir::new("strict-bad");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\nstrict_cr_lf = \"on\"\n", wav(CLIP)));
    let output = run_cli(&["p", "--config", &config]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("strict_cr_lf"), "{}", stderr(&output));
}

#[test]
fn a_database_from_the_previous_version_is_upgraded_by_the_next_run_and_not_by_a_check() {
    let dir = TempDir::new("bp-upgrade");
    let db = dir.0.join("old.db");
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE navtex_log (id INTEGER PRIMARY KEY, utc_timestamp TEXT NOT NULL,
                 signal_strength INTEGER NOT NULL, text_output TEXT NOT NULL);
             CREATE TABLE run_info (id INTEGER PRIMARY KEY, started_utc TEXT NOT NULL, frequency_khz REAL,
                 centre_freq_hz REAL NOT NULL, tones_inverted INTEGER NOT NULL, program_version TEXT NOT NULL);
             INSERT INTO run_info (started_utc, frequency_khz, centre_freq_hz, tones_inverted, program_version)
                 VALUES ('2026-11-01 10:00:00', 518.0, 1700.0, 0, '0.1.0');",
        )
        .unwrap();
    }
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\ndb_file = {}\nquiet = true\nfrequency = 518\n", wav(CLIP), literal(&db)));

    // Checking reads the database and changes nothing.
    let check = run_cli(&["p", "--config", &config, "--check-config"]);
    assert_eq!(check.status.code(), Some(0), "{}", stdout(&check));
    let conn = rusqlite::Connection::open(&db).unwrap();
    let columns: Vec<String> = conn.prepare("PRAGMA table_info(run_info)").unwrap().query_map([], |r| r.get(1)).unwrap().map(Result::unwrap).collect();
    assert!(
        !columns.contains(&"bandpass".to_string())
            && !columns.contains(&"input_rate_hz".to_string())
            && !columns.contains(&"strict_cr_lf".to_string()),
        "{columns:?}"
    );
    drop(conn);

    // A run upgrades it. The old row reads 0 and the new one says on.
    let run = run_cli(&["p", "--config", &config, "--bandpass", "--strict-cr-lf"]);
    assert!(run.status.success(), "{}", stderr(&run));
    assert_eq!(stderr(&run), "", "no warning about the upgrade");
    assert_eq!(bandpass_rows(&db), [0, 1]);
    assert_eq!(strict_rows(&db), [0, 1]);
    // The old run's sample rate is not known; the new one's is.
    assert_eq!(rate_rows(&db), [None, Some(48_000)]);
}

#[test]
fn a_run_records_the_input_rate_in_the_database_and_the_text_log_header() {
    let dir = TempDir::new("rate-record");
    let db = dir.0.join("r.db");
    let converted = dir.0.join("rate44.wav");
    write_ramp_wav(&converted, 44_100, 44_100);
    let logs_converted = dir.0.join("logs_converted");
    let logs_plain = dir.0.join("logs_plain");
    let body = |wav_file: &str, logs: &Path| {
        format!("mode = 'file'\nwav_file = '{wav_file}'\ndb_file = {}\nlog_dir = {}\nquiet = true\nfrequency = 518\n", literal(&db), literal(logs))
    };
    let first = write_config(&dir, &body(converted.to_str().unwrap(), &logs_converted));
    let run = run_cli(&["p", "--config", &first]);
    assert!(run.status.success(), "{}", stderr(&run));
    let log = only_log(&logs_converted);
    assert!(log.contains("# Input sample rate: 44100 Hz (converted to 48000 Hz)\n"), "{log}");

    let second = write_config(&dir, &body(&wav(CLIP), &logs_plain));
    let run = run_cli(&["p", "--config", &second]);
    assert!(run.status.success(), "{}", stderr(&run));
    let log = only_log(&logs_plain);
    assert!(!log.contains("Input sample rate"), "a file at 48000 Hz has no such line: {log}");

    assert_eq!(rate_rows(&db), [Some(44_100), Some(48_000)]);
}

#[test]
fn the_pass_band_follows_centre_freq() {
    let dir = TempDir::new("bp-centre");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\ncentre_freq = 1650\nbandpass = true\n", wav(CLIP)));
    let output = run_cli(&["p", "--config", &config]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("Band-pass filter: 1450 to 1850 Hz"), "{}", stdout(&output));
}

#[test]
fn no_bandpass_overrides_the_profile_and_the_two_options_cannot_be_combined() {
    let dir = TempDir::new("bp-override");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\nbandpass = true\n", wav(CLIP)));
    let on = run_cli(&["p", "--config", &config]);
    assert!(stdout(&on).contains("Band-pass filter: 1500 to 1900 Hz"), "{}", stdout(&on));
    let off = run_cli(&["p", "--config", &config, "--no-bandpass"]);
    assert!(off.status.success(), "{}", stderr(&off));
    assert!(!stdout(&off).contains("Band-pass"), "{}", stdout(&off));

    let check = run_cli(&["p", "--config", &config, "--check-config", "--no-bandpass"]);
    let text = stdout(&check);
    let row = text.lines().find(|l| l.trim_start().starts_with("bandpass")).unwrap().to_string();
    assert!(row.contains("false") && row.ends_with("(command line)"), "{row}");
    assert!(!text.contains("band-pass filter: on"), "{text}");

    let both = run_cli(&["p", "--config", &config, "--bandpass", "--no-bandpass"]);
    assert_eq!(both.status.code(), Some(2));
    assert!(stderr(&both).contains("--bandpass") && stderr(&both).contains("--no-bandpass"), "{}", stderr(&both));
}

#[test]
fn the_check_shows_the_filter_setting_and_the_band_it_passes() {
    let dir = TempDir::new("bp-check");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\nbandpass = true\n", wav(CLIP)));
    let output = run_cli(&["p", "--config", &config, "--check-config"]);
    assert_eq!(output.status.code(), Some(0), "{}", stdout(&output));
    let text = stdout(&output);
    let row = text.lines().find(|l| l.trim_start().starts_with("bandpass")).unwrap().to_string();
    assert!(row.contains("true") && !row.contains("("), "set in the file, so no note: {row}");
    assert!(flat(&text).contains("band-pass filter: on, 1500 to 1900 Hz (400 Hz wide, around centre_freq)"), "{text}");
    let default = run_cli(&["--wav", &wav(CLIP), "--check-config"]);
    let row = stdout(&default).lines().find(|l| l.trim_start().starts_with("bandpass")).unwrap().to_string();
    assert!(row.contains("false") && row.ends_with("(default)"), "{row}");
}

#[test]
fn a_centre_frequency_the_filter_cannot_use_is_refused_with_the_reason() {
    let dir = TempDir::new("bp-range");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\ncentre_freq = 200\n", wav(CLIP)));
    // Fine without the filter...
    assert!(run_cli(&["p", "--config", &config]).status.success());
    // ...refused with it, on the command line or in the file, to decode or to check.
    for args in [&["p", "--bandpass"][..], &["p", "--bandpass", "--check-config"][..]] {
        let mut all = args.to_vec();
        all.extend(["--config", &config]);
        let output = run_cli(&all);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {}", stdout(&output));
        let message = flat(&stderr(&output));
        assert!(message.contains("bandpass = true: the 400 Hz band-pass filter needs centre_freq to be between 300 and 23000 Hz, got 200"), "{message}");
    }
    let in_file = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\ncentre_freq = 200\nbandpass = true\n", wav(CLIP)));
    let output = run_cli(&["p", "--config", &in_file]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("bandpass = true: "), "{}", stderr(&output));
}

#[test]
fn bandpass_with_quiet_prints_nothing_and_still_fills_the_database() {
    let dir = TempDir::new("bp-quiet");
    let db = dir.0.join("b.db");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\ndb_file = {}\nquiet = true\nbandpass = true\n", wav(CLIP), literal(&db)));
    let output = run_cli(&["p", "--config", &config]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!((stdout(&output).as_str(), stderr(&output).as_str()), ("", ""));
    let rows: i64 = rusqlite::Connection::open(&db).unwrap().query_row("SELECT COUNT(*) FROM navtex_log", [], |r| r.get(0)).unwrap();
    assert!(rows > 5, "{rows}");
}

#[test]
fn the_level_meter_works_with_the_filter_on() {
    let output = run_cli(&["--wav", &wav(CLIP), "--level", "--bandpass"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("Band-pass filter: ") && text.contains("Level [") && text.contains("Quality"), "{text}");
}

#[test]
fn the_wav_option_replaces_the_profiles_file() {
    let dir = TempDir::new("wavopt");
    let config = write_config(&dir, "mode = 'file'\nwav_file = 'nonexistent.wav'\nidle_test = false\n");
    let output = run_cli(&["p", "--config", &config, "--wav", &wav(CLIP)]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), format!("Decoding file: {}\n{}", wav(CLIP), strict_text(&python_text(CLIP))));
}

#[test]
fn the_profiles_tone_settings_are_used() {
    // Tones swapped around: nothing sensible can be decoded, but the profile
    // must change the result, which proves the setting reaches the decoder.
    let dir = TempDir::new("tones");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\ntones_inverted = true\n", wav(CLIP)));
    let output = run_cli(&["p", "--config", &config]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_ne!(stdout(&output), format!("Decoding file: {}\n{}", wav(CLIP), python_text(CLIP)));
}

#[test]
fn settings_mistakes_exit_with_2_and_say_what_is_wrong() {
    let dir = TempDir::new("bad");
    let cases = [
        ("mode = 'tape'\n", "mode must be \"file\" or \"live\", got 'tape'"),
        ("mode = 'file'\n", "mode = \"file\" requires wav_file to be set"),
        ("loop_gain = 'x'\n", "loop_gain: expected float, got str ('x')"),
        ("mark_freq = 1785.0\n", "uses 'mark_freq', which is no longer used"),
        ("sync_windo = 3\n", "has unrecognized key 'sync_windo'"),
        ("weak_signal_lock = false\n", "weak_signal_lock = false is not supported"),
        ("window_type = 'hann'\n", "window_type = 'hann' is not supported"),
        ("oversample = 4\n", "oversample = 4 is not supported"),
        ("sample_rate = 4000\n", "sample_rate = 4000 is not supported: rates from 8000 to 384000 Hz are accepted"),
        ("sample_rate = 44101\n", "sample_rate = 44101: the sample rate 44101 Hz cannot be converted to 48000 Hz"),
        (
            "mode = 'live'\nsample_rate = 8000\ncentre_freq = 3200\n",
            "centre_freq (3200 Hz) puts the top tone at 3285 Hz, but with sample_rate = 8000",
        ),
    ];
    for (body, want) in cases {
        let config = write_config(&dir, body);
        let output = run_cli(&["p", "--config", &config]);
        assert_eq!(output.status.code(), Some(2), "{body}");
        assert_eq!(stdout(&output), "", "{body}");
        assert!(stderr(&output).contains(want), "{body}: {}", stderr(&output));
    }
}

#[test]
fn a_missing_profile_or_settings_file_exits_with_2() {
    let dir = TempDir::new("noprofile");
    let config = write_config(&dir, "mode = 'live'\n");
    let output = run_cli(&["other", "--config", &config]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("no profile named 'other'") && stderr(&output).contains("Available profiles: p"));

    let missing = dir.0.join("none.toml");
    let output = run_cli(&["p", "--config", missing.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("config file not found"), "{}", stderr(&output));
}

#[test]
fn old_settings_give_warnings_but_the_decoding_goes_ahead() {
    let dir = TempDir::new("warn");
    let config = write_config(
        &dir,
        &format!("mode = 'file'\nwav_file = '{}'\nsync_window = 250\nsignal_strength_window = 100\nidle_test = false\n", wav(CLIP)),
    );
    let output = run_cli(&["p", "--config", &config]);
    assert!(output.status.success(), "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("warning: [p] 'sync_window' is ignored"), "{message}");
    assert!(message.contains("warning: [p] 'signal_strength_window' is deprecated"), "{message}");
    assert_eq!(stdout(&output), format!("Decoding file: {}\n{}", wav(CLIP), strict_text(&python_text(CLIP))));

    // Warnings are shown even when the program is quiet.
    let db = dir.0.join("w.db");
    let config = write_config(
        &dir,
        &format!("mode = 'file'\nwav_file = '{}'\nsync_window = 250\ndb_file = {}\nquiet = true\n", wav(CLIP), literal(&db)),
    );
    let output = run_cli(&["p", "--config", &config]);
    assert!(stderr(&output).contains("'sync_window' is ignored"));
    assert_eq!(stdout(&output), "");
}

#[test]
fn a_log_that_cannot_be_opened_exits_with_1() {
    let dir = TempDir::new("badlog");
    let blocker = dir.0.join("file.txt");
    std::fs::write(&blocker, "x").unwrap();
    // A folder cannot be made inside a file.
    let config = write_config(
        &dir,
        &format!("mode = 'file'\nwav_file = '{}'\nlog_dir = {}\n", wav(CLIP), literal(&blocker.join("logs"))),
    );
    let output = run_cli(&["p", "--config", &config]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("error: could not open log output"), "{}", stderr(&output));
    assert_eq!(stdout(&output), format!("Decoding file: {}\n", wav(CLIP)), "nothing is decoded");
}

#[test]
fn a_missing_file_exits_with_1_and_says_why() {
    let dir = TempDir::new("missing");
    let path = dir.0.join("nothing.wav");
    let output = run_cli(&["--wav", path.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout(&output), "", "no status line for a file that could not be opened");
    assert!(stderr(&output).starts_with("error: cannot open "), "{}", stderr(&output));
}

/// Writes a mono 16-bit WAV at `rate` holding `frames` frames of a ramp.
fn write_ramp_wav(path: &std::path::Path, rate: u32, frames: usize) {
    let spec = hound::WavSpec { channels: 1, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for i in 0..frames {
        writer.write_sample((i % 100) as i16).unwrap();
    }
    writer.finalize().unwrap();
}

#[test]
fn a_file_at_a_rate_that_cannot_be_converted_is_refused_before_decoding() {
    let dir = TempDir::new("rate");
    let path = dir.0.join("rate.wav");
    write_ramp_wav(&path, 4_000, 1000);
    let output = run_cli(&["--wav", path.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout(&output), "");
    let message = stderr(&output);
    assert!(message.contains("4000 Hz") && message.contains("48000 Hz") && message.contains("not supported"), "{message}");
}

#[test]
fn a_file_at_another_rate_is_decoded_and_the_conversion_is_announced() {
    let dir = TempDir::new("rate44");
    let path = dir.0.join("rate44.wav");
    write_ramp_wav(&path, 44_100, 44_100);
    let output = run_cli(&["--wav", path.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let text = stdout(&output);
    let want = format!("Decoding file: {}\nResampling from 44100 Hz to 48000 Hz\n", path.display());
    assert!(text.starts_with(&want), "{text}");
    // A file already at 48000 Hz says nothing about conversion.
    let plain = run_cli(&["--wav", &wav(CLIP)]);
    assert!(!stdout(&plain).contains("Resampling"), "{}", stdout(&plain));
}

#[test]
fn the_check_says_when_a_recording_will_be_resampled() {
    let dir = TempDir::new("check44");
    let path = dir.0.join("rate44.wav");
    write_ramp_wav(&path, 44_100, 1000);
    let output = run_cli(&["--wav", path.to_str().unwrap(), "--check-config"]);
    assert_eq!(output.status.code(), Some(0), "{}", stdout(&output));
    // The report wraps long lines, so compare with the wrapping removed.
    let flat = stdout(&output).split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(flat.contains("can be read (resampling from 44100 Hz to 48000 Hz)"), "{flat}");
}

#[test]
fn a_file_that_is_not_a_wav_exits_with_1() {
    let dir = TempDir::new("notwav");
    let path = dir.0.join("text.wav");
    std::fs::write(&path, "just some text").unwrap();
    let output = run_cli(&["--wav", path.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("not a readable WAV file"), "{}", stderr(&output));
}

#[test]
fn a_cut_short_recording_decodes_what_is_there_then_reports_the_error() {
    let dir = TempDir::new("cut");
    let path = dir.0.join("cut.wav");
    let mut bytes = std::fs::read(vectors().join("real_clip1").join("input.wav")).unwrap();
    bytes.truncate(bytes.len() / 2); // the header still says the whole length
    std::fs::write(&path, &bytes).unwrap();

    let output = run_cli(&["--wav", path.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    let text = stdout(&output);
    let body = text.strip_prefix(&format!("Decoding file: {}\n", path.to_str().unwrap())).expect("status line");
    let full = python_text("real_clip1");
    // Half the recording is about 32 seconds, which is roughly 100 characters of text.
    assert!(body.len() > 60, "the first half should have been decoded: {body:?}");
    assert!(body.starts_with(&full[..60]), "the text should begin as the whole recording's does");
    let message = stderr(&output);
    assert!(message.contains("error:") && message.contains("ended early or is damaged"), "{message}");
}

// --- Step 6: live audio, the level meter, stopping ---------------------------
//
// These tests must pass on a computer with or without a sound card, and must
// never wait for live audio, so they only try devices that cannot exist.

#[test]
fn listing_devices_works_with_or_without_a_sound_card() {
    let output = run_cli(&["--list-devices"]);
    match output.status.code() {
        Some(0) => {
            assert!(stdout(&output).starts_with("Audio input devices ("), "{}", stdout(&output));
            assert!(stdout(&output).contains("  0: "), "{}", stdout(&output));
            assert!(stdout(&output).contains("device = ..."));
        }
        Some(1) => assert!(stderr(&output).contains("error:"), "{}", stderr(&output)),
        other => panic!("unexpected exit status {other:?}: {}", stderr(&output)),
    }
}

#[test]
fn a_live_profile_can_ask_for_another_sample_rate_and_a_recording_ignores_it() {
    let dir = TempDir::new("live-rate");
    // The rate is accepted: what stops this run is the device, as it would be at 48000 Hz.
    let config = write_config(&dir, "mode = 'live'\nsample_rate = 44100\ndevice = 99\n");
    let output = run_cli(&["p", "--config", &config]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(!stderr(&output).contains("sample_rate"), "{}", stderr(&output));

    // A recording has its own rate: the setting neither changes it nor is announced.
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\nsample_rate = 22050\n", wav(CLIP)));
    let output = run_cli(&["p", "--config", &config]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(!stdout(&output).contains("Resampling"), "{}", stdout(&output));
}

#[test]
fn a_live_profile_with_a_device_that_does_not_exist_exits_with_1() {
    let dir = TempDir::new("nodevice");
    for (setting, want) in [
        ("device = 99", "device 99 does not exist"),
        ("device = '99'", "device 99 does not exist"),
        ("device = 'no-such-device-xyz'", "has \"no-such-device-xyz\" in its name"),
    ] {
        let config = write_config(&dir, &format!("mode = 'live'\n{setting}\n"));
        let output = run_cli(&["p", "--config", &config]);
        assert_eq!(output.status.code(), Some(1), "{setting}: {}", stderr(&output));
        assert_eq!(stdout(&output), "", "{setting}");
        assert!(stderr(&output).contains(want), "{setting}: {}", stderr(&output));
    }
}

#[test]
fn the_level_meter_shows_the_level_and_quality_and_logs_nothing() {
    let dir = TempDir::new("level");
    let logs = dir.0.join("logs");
    let db = dir.0.join("l.db");
    let config = write_config(
        &dir,
        &format!("mode = 'file'\nwav_file = '{}'\nlog_dir = {}\ndb_file = {}\n", wav(CLIP), literal(&logs), literal(&db)),
    );
    let output = run_cli(&["p", "--config", &config, "--level"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.starts_with(&format!("Decoding file: {}\nInput level meter: nothing is logged.\n", wav(CLIP))), "{text}");
    let redraws = text.matches('\r').count();
    assert!(redraws > 100, "about ten readings a second: {redraws}");
    assert!(text.contains("Level [") && text.contains(" dBFS") && text.contains("Quality"), "{text}");
    assert!(text.contains("Locked") && text.contains("Searching"), "the recording starts unlocked and then locks");
    assert!(!text.contains("STORM"), "the decoded text is not printed");
    assert!(!logs.exists() && !db.exists(), "nothing is logged in level mode");
}

#[test]
fn the_level_meter_cannot_be_combined_with_quiet() {
    let dir = TempDir::new("levelq");
    let db = dir.0.join("q.db");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\ndb_file = {}\nquiet = true\n", wav(CLIP), literal(&db)));
    let output = run_cli(&["p", "--config", &config, "--level"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("--level"), "{}", stderr(&output));
}

/// Waits (up to 10 s) for the program to have opened its database, which it
/// does after installing its Ctrl+C handler; a signal sent earlier would kill it.
#[cfg(unix)]
fn wait_until_started(db: &std::path::Path) {
    for _ in 0..200 {
        if db.exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("the program did not start");
}

/// Ctrl+C in the middle of a recording: the text so far is kept, the logs are
/// closed and the program says so and exits normally.
///
/// The recording is fed through a named pipe, so the test controls exactly
/// when the program is in the middle of reading it.
#[cfg(unix)]
#[test]
fn ctrl_c_stops_decoding_cleanly_and_keeps_the_logs() {
    use std::io::Write;
    use std::process::Stdio;

    let dir = TempDir::new("ctrlc");
    let fifo = dir.0.join("live.wav");
    assert!(Command::new("mkfifo").arg(&fifo).status().unwrap().success(), "mkfifo failed");
    let db = dir.0.join("c.db");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = {}\ndb_file = {}\n", literal(&fifo), literal(&db)));
    let bytes = std::fs::read(vectors().join("real_clip1").join("input.wav")).unwrap();

    let child = Command::new(env!("CARGO_BIN_EXE_navwhisper"))
        .args(["p", "--config", &config])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id().to_string();
    let mut pipe = std::fs::OpenOptions::new().write(true).open(&fifo).unwrap();
    // Half of the recording, then a pause with the program waiting for more.
    let first = bytes.len() / 2;
    pipe.write_all(&bytes[..first]).unwrap();
    pipe.flush().unwrap();
    wait_until_started(&db);
    std::thread::sleep(std::time::Duration::from_millis(700));
    assert!(Command::new("kill").args(["-INT", &pid]).status().unwrap().success());
    std::thread::sleep(std::time::Duration::from_millis(200));
    // The rest arrives; the program has been asked to stop, so it must not decode it.
    let _ = pipe.write_all(&bytes[first..]);
    drop(pipe);

    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.ends_with("\n\nStopped by user.\n"), "{text:?}");
    let status = format!("Decoding file: {}\nLogging decoded lines to database: {}\n", fifo.display(), db.display());
    let body = text.strip_prefix(&status).unwrap();
    let body = body.strip_suffix("\n\nStopped by user.\n").unwrap();
    let full = python_text("real_clip1");
    assert!(body.len() > 60 && body.len() < full.len() - 30, "stopped part-way: {} of {}", body.len(), full.len());
    assert!(full.starts_with(&body[..body.len() - 20]), "what was decoded is the start of the full text\n{body:?}\n{full:?}");

    // The database was closed properly with the lines so far in it.
    let rows: i64 = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM navtex_log", [], |r| r.get(0))
        .unwrap();
    assert!(rows >= 5, "{rows}");
}

/// In quiet mode nothing goes to the console, but a stop with Ctrl+C is
/// still acknowledged, on stderr and without blank lines.
#[cfg(unix)]
#[test]
fn ctrl_c_in_quiet_mode_says_stopped_by_user_on_stderr_only() {
    use std::io::Write;
    use std::process::Stdio;

    let dir = TempDir::new("ctrlcq");
    let fifo = dir.0.join("live.wav");
    assert!(Command::new("mkfifo").arg(&fifo).status().unwrap().success(), "mkfifo failed");
    let db = dir.0.join("q.db");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = {}\ndb_file = {}\n", literal(&fifo), literal(&db)));
    let bytes = std::fs::read(vectors().join("real_clip1").join("input.wav")).unwrap();

    let child = Command::new(env!("CARGO_BIN_EXE_navwhisper"))
        .args(["p", "--config", &config, "--quiet"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id().to_string();
    let mut pipe = std::fs::OpenOptions::new().write(true).open(&fifo).unwrap();
    pipe.write_all(&bytes[..bytes.len() / 2]).unwrap();
    pipe.flush().unwrap();
    wait_until_started(&db);
    std::thread::sleep(std::time::Duration::from_millis(700));
    assert!(Command::new("kill").args(["-INT", &pid]).status().unwrap().success());
    // Give the program time to act on the signal before the input ends.
    std::thread::sleep(std::time::Duration::from_millis(300));
    drop(pipe);

    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(stdout(&output), "", "quiet mode prints nothing on stdout");
    assert_eq!(stderr(&output), "Stopped by user.\n");
}

// --- The frequency label -----------------------------------------------------

/// The `run_info` rows of a database: frequency (None = no label) and centre frequency.
fn run_info(db: &Path) -> Vec<(Option<f64>, f64)> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut statement = conn.prepare("SELECT frequency_khz, centre_freq_hz FROM run_info ORDER BY id").unwrap();
    statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect()
}

fn log_line_count(db: &Path) -> i64 {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.query_row("SELECT COUNT(*) FROM navtex_log", [], |r| r.get(0)).unwrap()
}

#[test]
fn the_frequency_label_is_shown_and_written_to_the_text_log_and_the_database() {
    let dir = TempDir::new("freq-label");
    let logs = dir.0.join("logs");
    let db = dir.0.join("log.db");
    // The profile says 490; the command line wins.
    let config = write_config(
        &dir,
        &format!(
            "mode = 'file'\nwav_file = '{}'\nlog_dir = {}\ndb_file = {}\nfrequency = 490\ncentre_freq = 1700.0\n",
            wav(CLIP),
            literal(&logs),
            literal(&db)
        ),
    );
    let output = run_cli(&["p", "--config", &config, "--frequency", "518"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stderr(&output), "");
    assert!(stdout(&output).starts_with(&format!("Frequency: 518 kHz\nDecoding file: {}", wav(CLIP))));

    let log_file = std::fs::read_dir(&logs).unwrap().next().unwrap().unwrap().path();
    let log = std::fs::read_to_string(log_file).unwrap();
    assert!(log.contains("# Frequency: 518 kHz\n# Strict CR/LF: on\n#\n"), "{log}");

    assert_eq!(run_info(&db), vec![(Some(518.0), 1700.0)]);
}

#[test]
fn a_profile_frequency_is_used_when_the_command_line_gives_none() {
    let dir = TempDir::new("freq-profile");
    let db = dir.0.join("log.db");
    let config = write_config(
        &dir,
        &format!("mode = 'file'\nwav_file = '{}'\ndb_file = {}\nfrequency = 4209.5\n", wav(CLIP), literal(&db)),
    );
    let output = run_cli(&["p", "--config", &config]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).starts_with("Frequency: 4209.5 kHz\n"));
    assert_eq!(run_info(&db), vec![(Some(4209.5), 1700.0)]);
}

#[test]
fn a_run_with_no_label_prints_no_frequency_and_records_a_null() {
    let dir = TempDir::new("freq-none");
    let db = dir.0.join("log.db");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\ndb_file = {}\n", wav(CLIP), literal(&db)));
    let output = run_cli(&["p", "--config", &config]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stderr(&output), "");
    assert!(!stdout(&output).contains("Frequency"), "{}", stdout(&output));
    assert_eq!(run_info(&db), vec![(None, 1700.0)]);
}

#[test]
fn an_unlisted_frequency_gives_a_warning_and_is_still_used() {
    let output = run_cli(&["--wav", &wav(CLIP), "--frequency", "4228"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).starts_with("Frequency: 4228 kHz\n"));
    let err = stderr(&output);
    assert!(err.starts_with("warning: frequency = 4228 kHz is not one of the known NAVTEX frequencies"), "{err}");
    assert!(err.contains("424, 486, 490, 518, 4209.5 kHz"), "{err}");
}

#[test]
fn a_frequency_that_is_not_a_positive_number_exits_with_2() {
    for bad in ["0", "-518", "nan", "abc"] {
        let output = run_cli(&["--wav", &wav(CLIP), "--frequency", bad]);
        assert_eq!(output.status.code(), Some(2), "{bad}: {}", stderr(&output));
        assert_eq!(stdout(&output), "", "{bad}");
    }
    let zero = run_cli(&["--wav", &wav(CLIP), "--frequency", "0"]);
    assert!(stderr(&zero).contains("frequency must be a positive number of kHz"), "{}", stderr(&zero));
}

#[test]
fn a_profile_with_a_bad_frequency_exits_with_2() {
    let dir = TempDir::new("freq-bad");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\nfrequency = \"518\"\n", wav(CLIP)));
    let output = run_cli(&["p", "--config", &config]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("frequency: expected float, got str ('518')"), "{}", stderr(&output));
}

#[test]
fn a_different_frequency_on_an_existing_database_warns_even_in_quiet_mode_and_still_logs() {
    let dir = TempDir::new("freq-mismatch");
    let db = dir.0.join("log.db");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\ndb_file = {}\n", wav(CLIP), literal(&db)));

    let first = run_cli(&["p", "--config", &config, "--frequency", "490"]);
    assert!(first.status.success() && stderr(&first).is_empty(), "{}", stderr(&first));
    let lines_after_first = log_line_count(&db);
    assert!(lines_after_first > 0);

    // The same frequency again: no warning.
    let again = run_cli(&["p", "--config", &config, "--frequency", "490", "--quiet"]);
    assert!(again.status.success() && stderr(&again).is_empty(), "{}", stderr(&again));

    // A different one: a warning that names both, and the run goes ahead.
    let other = run_cli(&["p", "--config", &config, "--frequency", "518", "--quiet"]);
    assert!(other.status.success(), "{}", stderr(&other));
    let err = stderr(&other);
    assert!(err.starts_with("warning: "), "{err}");
    assert!(err.contains("was last used for 490 kHz but this run is labelled 518 kHz"), "{err}");
    assert!(log_line_count(&db) > lines_after_first * 2, "the lines were still stored");
    assert_eq!(run_info(&db).iter().map(|r| r.0).collect::<Vec<_>>(), [Some(490.0), Some(490.0), Some(518.0)]);
}

#[test]
fn a_database_from_before_the_label_gains_the_run_table_and_keeps_its_lines() {
    let dir = TempDir::new("freq-old-db");
    let db = dir.0.join("old.db");
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE navtex_log (id INTEGER PRIMARY KEY, utc_timestamp TEXT NOT NULL,
                 signal_strength INTEGER NOT NULL, text_output TEXT NOT NULL);
             INSERT INTO navtex_log (utc_timestamp, signal_strength, text_output)
                 VALUES ('2026-10-01 00:00:00', 50, 'OLD LINE');",
        )
        .unwrap();
    }
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\ndb_file = {}\n", wav(CLIP), literal(&db)));
    let output = run_cli(&["p", "--config", &config, "--frequency", "518"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stderr(&output), "", "a first label on an old database is not a mismatch");
    let conn = rusqlite::Connection::open(&db).unwrap();
    let old: String =
        conn.query_row("SELECT text_output FROM navtex_log WHERE id = 1", [], |r| r.get(0)).unwrap();
    assert_eq!(old, "OLD LINE");
    assert_eq!(run_info(&db), vec![(Some(518.0), 1700.0)]);
}

// --- The built-in guide ------------------------------------------------------

#[test]
fn the_guide_lists_its_topics_and_prints_one() {
    let list = run_cli(&["--guide"]);
    assert!(list.status.success(), "{}", stderr(&list));
    assert_eq!(stderr(&list), "");
    let text = stdout(&list);
    for want in ["NAVWHISPER GUIDE", "start", "settings", "audio", "troubleshooting"] {
        assert!(text.contains(want), "{want}: {text}");
    }

    let start = run_cli(&["--guide", "start"]);
    assert!(start.status.success(), "{}", stderr(&start));
    assert_eq!(stderr(&start), "");
    let text = stdout(&start);
    assert!(text.starts_with("GETTING STARTED\n"), "{text}");
    assert!(text.contains("navwhisper --list-devices") && text.contains("navwhisper live --level"), "{text}");
    assert!(text.ends_with('\n'));

    // The start of a name is enough, and case does not matter.
    assert_eq!(stdout(&run_cli(&["--guide", "SETT"])), stdout(&run_cli(&["--guide", "settings"])));
}

#[test]
fn the_guide_needs_no_settings_file_and_ignores_the_other_options() {
    let output = run_cli(&["--guide", "start", "--config", "does_not_exist.toml", "--wav", "missing.wav"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).starts_with("GETTING STARTED"));
    // `--guide` after a profile name works too.
    assert!(run_cli(&["live", "--guide"]).status.success());
}

#[test]
fn an_unknown_or_ambiguous_guide_topic_exits_with_2_and_lists_the_topics() {
    let unknown = run_cli(&["--guide", "nonsense"]);
    assert_eq!(unknown.status.code(), Some(2));
    assert_eq!(stdout(&unknown), "");
    let message = stderr(&unknown);
    assert!(message.contains("no guide topic called 'nonsense'") && message.contains("settings"), "{message}");

    let ambiguous = run_cli(&["--guide", "s"]);
    assert_eq!(ambiguous.status.code(), Some(2));
    assert!(stderr(&ambiguous).contains("start or settings"), "{}", stderr(&ambiguous));
}

#[test]
fn every_topic_in_the_list_can_be_shown() {
    let list = stdout(&run_cli(&["--guide"]));
    assert!(!list.contains("coming soon"), "{list}");
    for name in ["start", "settings", "audio", "output", "frequencies", "troubleshooting"] {
        let output = run_cli(&["--guide", name]);
        assert!(output.status.success(), "{name}");
        assert!(stdout(&output).starts_with(&name.to_uppercase()) || name == "start", "{name}");
        assert!(!stdout(&output).contains("not been written"), "{name}");
    }
}

/// The `--word` options in some text.
fn long_options(text: &str) -> std::collections::BTreeSet<String> {
    let mut found = std::collections::BTreeSet::new();
    let bytes: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i + 2 < bytes.len() {
        let starts_word = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        if starts_word && bytes[i] == '-' && bytes[i + 1] == '-' && bytes[i + 2].is_ascii_lowercase() {
            let word: String = bytes[i..].iter().take_while(|c| c.is_ascii_lowercase() || **c == '-').collect();
            found.insert(word.trim_end_matches('-').to_string());
            i += word.len();
        } else {
            i += 1;
        }
    }
    found
}

#[test]
fn the_guide_covers_every_option_and_invents_none() {
    let help = long_options(&stdout(&run_cli(&["--help"])));
    let guide = long_options(&stdout(&run_cli(&["--guide", "all"])));
    assert!(help.len() >= 9, "{help:?}");
    let missing: Vec<_> = help.difference(&guide).collect();
    assert!(missing.is_empty(), "options that --help lists but the guide never mentions: {missing:?}");
    let invented: Vec<_> = guide.difference(&help).collect();
    assert!(invented.is_empty(), "options that the guide mentions but the program does not have: {invented:?}");
}

#[test]
fn every_profile_key_the_guide_shows_is_accepted_by_the_program() {
    // The example profile in the start topic, run for real against a recording.
    let dir = TempDir::new("guide-example");
    let text = stdout(&run_cli(&["--guide", "start"]));
    let block: Vec<&str> = text.lines().skip_while(|l| l.trim() != "[live]").take_while(|l| !l.trim().is_empty()).collect();
    let mut body = String::new();
    for line in &block[1..] {
        let line = line.trim_start();
        // Point the example at things that exist here.
        if line.starts_with("mode") {
            body.push_str("mode = 'file'\n");
        } else if line.starts_with("device") {
            body.push_str(&format!("wav_file = '{}'\n", wav(CLIP)));
        } else if line.starts_with("log_dir") {
            body.push_str(&format!("log_dir = {}\n", literal(&dir.0.join("logs"))));
        } else if line.starts_with("db_file") {
            body.push_str(&format!("db_file = {}\n", literal(&dir.0.join("navtex.db"))));
        } else {
            body.push_str(&format!("{line}\n"));
        }
    }
    let config = write_config(&dir, &body);
    let output = run_cli(&["p", "--config", &config, "--quiet"]);
    assert!(output.status.success(), "{}\n{body}", stderr(&output));
    assert_eq!(stderr(&output), "");
    assert_eq!(run_info(&dir.0.join("navtex.db")), vec![(Some(518.0), 1700.0)]);
}

// --- The audio, output, frequencies and troubleshooting topics ----------------

/// The indented lines of `topic` that start a SQL statement, each joined with
/// its continuation lines, up to the semicolon.
fn sql_examples(topic: &str) -> Vec<String> {
    let text = stdout(&run_cli(&["--guide", topic]));
    let mut found = Vec::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if current.is_none() && trimmed.starts_with("SELECT ") {
            current = Some(String::new());
        }
        if let Some(statement) = current.as_mut() {
            statement.push_str(trimmed);
            statement.push(' ');
            if trimmed.ends_with(';') {
                found.push(current.take().unwrap());
            }
        }
    }
    found
}

#[test]
fn the_sql_examples_in_the_output_topic_run_on_a_real_database() {
    let dir = TempDir::new("guide-sql");
    let db = dir.0.join("navtex.db");
    let config = write_config(
        &dir,
        &format!("mode = 'file'\nwav_file = '{}'\ndb_file = {}\nquiet = true\nfrequency = 518\n", wav(CLIP), literal(&db)),
    );
    assert!(run_cli(&["p", "--config", &config]).status.success());
    let examples = sql_examples("output");
    assert!(examples.len() >= 5, "{examples:?}");
    let conn = rusqlite::Connection::open(&db).unwrap();
    let mut rows_returned = 0;
    for sql in &examples {
        let mut statement = conn.prepare(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
        let columns = statement.column_count();
        let mut rows = statement.query([]).unwrap_or_else(|e| panic!("{sql}: {e}"));
        while let Some(row) = rows.next().unwrap() {
            assert!(row.as_ref().column_count() == columns);
            rows_returned += 1;
        }
    }
    assert!(rows_returned > 0, "the examples found nothing in a database with decoded text");
    // The columns the topic lists are the real ones.
    let text = stdout(&run_cli(&["--guide", "output"]));
    let mut columns = conn.prepare("PRAGMA table_info(navtex_log)").unwrap();
    let names: Vec<String> = columns.query_map([], |r| r.get(1)).unwrap().map(|n| n.unwrap()).collect();
    for name in &names {
        assert!(text.contains(&format!("\n  {name}")), "the output topic does not describe column {name}");
    }
    let mut run_columns = conn.prepare("PRAGMA table_info(run_info)").unwrap();
    let run_names: Vec<String> = run_columns.query_map([], |r| r.get(1)).unwrap().map(|n| n.unwrap()).collect();
    for name in run_names.iter().filter(|n| n.as_str() != "id") {
        assert!(text.contains(name.as_str()), "the output topic does not mention run_info.{name}");
    }
}

#[test]
fn the_text_log_line_in_the_output_topic_has_the_shape_of_a_real_one() {
    let dir = TempDir::new("guide-log");
    let logs = dir.0.join("logs");
    let config = write_config(
        &dir,
        &format!("mode = 'file'\nwav_file = '{}'\nlog_dir = {}\nquiet = true\nfrequency = 518\n", wav(CLIP), literal(&logs)),
    );
    assert!(run_cli(&["p", "--config", &config]).status.success());
    let file = std::fs::read_dir(&logs).unwrap().next().unwrap().unwrap().path();
    let real = std::fs::read_to_string(&file).unwrap();
    let name = file.file_name().unwrap().to_str().unwrap().to_string();
    assert!(name.starts_with("navtex_") && name.ends_with("Z.txt") && name.len() == "navtex_YYYYMMDD_HHMMSSZ.txt".len(), "{name}");
    let shape = |line: &str| -> bool {
        let b = line.as_bytes();
        // [YYYYMMDD HH:MM:SS QQ] text
        b.len() > 22
            && b[0] == b'['
            && b[1..9].iter().all(u8::is_ascii_digit)
            && b[9] == b' '
            && b[10..12].iter().all(u8::is_ascii_digit)
            && b[12] == b':'
            && b[15] == b':'
            && b[16..18].iter().all(u8::is_ascii_digit)
            && b[18] == b' '
            && b[19..21].iter().all(u8::is_ascii_digit)
            && b[21] == b']'
            && b[22] == b' '
    };
    let guide = stdout(&run_cli(&["--guide", "output"]));
    let example = guide.lines().find(|l| l.trim_start().starts_with('[')).expect("an example line").trim_start();
    assert!(shape(example), "{example}");
    let first = real.lines().find(|l| !l.starts_with('#')).expect("a decoded line");
    assert!(shape(first), "{first}");
    assert!(real.lines().any(|l| l.starts_with("# Frequency: 518 kHz")), "{real}");
    assert!(guide.contains("# Frequency") || guide.contains("frequency label"));
}

#[test]
fn the_meter_line_in_the_audio_topic_is_what_the_program_draws() {
    // The topic splits the one real line in two; join them and compare with
    // the program's own rendering.
    let text = stdout(&run_cli(&["--guide", "audio"]));
    let lines: Vec<&str> = text.lines().collect();
    let at = lines.iter().position(|l| l.trim_start().starts_with("Level [")).expect("the meter example");
    let first = lines[at].trim_start();
    let second = lines[at + 1].trim().trim_start_matches("(the same line continues)");
    let joined = format!("{first}{second}");
    let real = navwhisper_cli::level::render(&navwhisper_cli::level::Reading { rms_db: -30.0, peak_db: -12.5 }, 37, true);
    assert_eq!(joined.trim_end(), real.trim_end());
    assert!(text.contains(&format!("{} characters", real.len())), "the topic must give the real width, {}", real.len());
}

#[test]
fn the_messages_the_troubleshooting_and_audio_topics_quote_are_the_ones_the_program_prints() {
    let dir = TempDir::new("guide-messages");
    let troubleshooting = stdout(&run_cli(&["--guide", "troubleshooting"]));

    // No arguments.
    let none = stderr(&run_cli(&[]));
    assert!(none.contains("give a profile name, or --wav FILE"), "{none}");
    let flat_trouble = troubleshooting.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(flat_trouble.contains("give a profile name, or --wav FILE"));

    // An unknown profile.
    let config = write_config(&dir, "mode = 'file'\n");
    let unknown = run_cli(&["nosuch", "--config", &config]);
    assert_eq!(unknown.status.code(), Some(2));
    assert!(stderr(&unknown).contains("no profile named 'nosuch'") && stderr(&unknown).contains("Available profiles: p"), "{}", stderr(&unknown));
    assert!(flat_trouble.contains("no profile named 'x' in navtex.toml. Available profiles:"));

    // A recording at a rate that cannot be converted, and one cut short.
    let wrong_rate = dir.0.join("rate.wav");
    write_ramp_wav(&wrong_rate, 4_000, 100);
    let output = run_cli(&["--wav", wrong_rate.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("the sample rate 4000 Hz is not supported: rates from 8000 to 384000 Hz can be converted"), "{}", stderr(&output));
    assert!(flat_trouble.contains("the sample rate 4000 Hz is not supported: rates from 8000 to 384000 Hz can be converted"));

    let whole = std::fs::read(wav(CLIP)).unwrap();
    let cut = dir.0.join("cut.wav");
    std::fs::write(&cut, &whole[..whole.len() / 2]).unwrap();
    let output = run_cli(&["--wav", cut.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(stderr(&output).contains("the file ended early or is damaged"), "{}", stderr(&output));
    assert!(flat_trouble.contains("the file ended early or is damaged"));

    // Quiet mode without an output.
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\nquiet = true\n", wav(CLIP)));
    let output = run_cli(&["p", "--config", &config]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("quiet = true needs log_dir or db_file"), "{}", stderr(&output));

    // Messages that need a sound card to produce are checked against the source.
    let audio_topic = stdout(&run_cli(&["--guide", "audio"]));
    let audio_source = include_str!("../src/audio.rs");
    let main_source = include_str!("../src/main.rs");
    let overrun_source = include_str!("../src/overrun.rs");
    let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (audio_flat, trouble_flat) = (flat(&audio_topic), flat(&troubleshooting));
    // (the topic's text, what the topic quotes, the source file, the start of
    // the message in that source, before any value is filled in)
    for (topic, quote, source, in_source) in [
        (&trouble_flat, "cannot record at 48000 Hz", audio_source, "cannot record at "),
        (&audio_flat, "can record at", main_source, "can record at: "),
        (&audio_flat, "the audio input failed", audio_source, "the audio input failed"),
        (&audio_flat, "audio buffer overrun: some audio may have been lost", overrun_source, "audio buffer overrun: some audio may have been lost"),
        (&audio_flat, "more in the last 60 s", overrun_source, " more in the last "),
        (&trouble_flat, "no audio input device has", audio_source, "no audio input device has"),
        (&trouble_flat, "matches more than one audio input device", audio_source, "matches more than one audio input device"),
    ] {
        assert!(topic.contains(quote), "the topic does not quote {quote:?}");
        assert!(source.contains(in_source), "the source no longer says {quote:?}");
    }
}

#[test]
fn the_exit_statuses_the_troubleshooting_topic_gives_are_the_real_ones() {
    let text = stdout(&run_cli(&["--guide", "troubleshooting"]));
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(flat.contains("0 means all is well") && flat.contains("1 means the audio") && flat.contains("2 means a mistake"));
    let help = stdout(&run_cli(&["--help"]));
    let help_flat: String = help.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(help_flat.contains("Exit status"), "{help}");
    assert_eq!(run_cli(&["--wav", "does-not-exist.wav"]).status.code(), Some(1));
    assert_eq!(run_cli(&["--bogus"]).status.code(), Some(2));
    assert_eq!(run_cli(&["--wav", &wav(CLIP), "--quiet", "--frequency", "518"]).status.code(), Some(2)); // quiet needs an output
    assert_eq!(run_cli(&["--wav", &wav(CLIP)]).status.code(), Some(0));
}

#[test]
fn the_frequencies_topic_lists_the_frequencies_the_program_knows_and_nothing_else() {
    let text = stdout(&run_cli(&["--guide", "frequencies"]));
    for known in ["518 kHz", "490 kHz", "4209.5 kHz", "424 kHz", "486 kHz"] {
        assert!(text.contains(&format!("\n  {known}")), "the topic does not list {known}");
    }
    // The warning for an unlisted frequency names the same five.
    let output = run_cli(&["--wav", &wav(CLIP), "--frequency", "999"]);
    assert!(stderr(&output).contains("424, 486, 490, 518, 4209.5 kHz"), "{}", stderr(&output));
    let listed = text.lines().filter(|l| l.starts_with("  ") && l.contains(" kHz ") && l.trim_start().chars().next().is_some_and(|c| c.is_ascii_digit())).count();
    assert_eq!(listed, 5);
}

// --- --write-example-config and --check-config --------------------------------------

fn run_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_navwhisper")).args(args).current_dir(dir).output().expect("cannot run navwhisper")
}

fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Every file in `dir` with its size and modification time, to show that nothing changed.
fn snapshot(dir: &Path) -> Vec<(String, u64, std::time::SystemTime)> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .map(|e| (e.file_name().to_string_lossy().to_string(), e.metadata().unwrap().len(), e.metadata().unwrap().modified().unwrap()))
        .collect();
    entries.sort();
    entries
}

#[test]
fn the_example_settings_are_written_where_asked_and_the_next_steps_are_shown() {
    let dir = TempDir::new("write-example");
    let target = dir.0.join("my settings.toml");
    let output = run_cli(&["--write-example-config", target.to_str().unwrap()]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stderr(&output), "");
    let text = stdout(&output);
    assert!(text.starts_with("Wrote the example settings to "), "{text}");
    assert!(text.contains("--guide settings") && text.contains("--list-devices"), "{text}");
    // A file that is not the default name must be named in the commands that follow.
    assert!(text.contains(&format!("navwhisper live --config \"{}\" --check-config", target.to_str().unwrap())), "{text}");
    let written = std::fs::read(&target).unwrap();
    assert_eq!(written, std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../navtex.example.toml")).unwrap());
    assert!(!written.starts_with(&[0xEF, 0xBB, 0xBF]) && written.is_ascii(), "plain ASCII, no byte order mark");
}

#[test]
fn with_no_file_name_the_settings_go_to_navtex_toml_in_the_current_folder() {
    let dir = TempDir::new("write-example-default");
    let output = run_in(&dir.0, &["--write-example-config"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(dir.0.join("navtex.toml").is_file());
    let text = stdout(&output);
    assert!(text.starts_with("Wrote the example settings to navtex.toml."), "{text}");
    assert!(text.contains("navwhisper live --check-config") && !text.contains("--config"), "{text}");
}

#[test]
fn an_existing_settings_file_is_never_replaced() {
    let dir = TempDir::new("write-example-exists");
    let target = dir.0.join("navtex.toml");
    std::fs::write(&target, "[mine]\nmode = 'live'\n").unwrap();
    let output = run_in(&dir.0, &["--write-example-config"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout(&output), "");
    assert!(stderr(&output).contains("navtex.toml already exists, so it was left as it is"), "{}", stderr(&output));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "[mine]\nmode = 'live'\n");

    let missing = run_cli(&["--write-example-config", dir.0.join("no-folder/x.toml").to_str().unwrap()]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(stderr(&missing).contains("the folder does not exist"), "{}", stderr(&missing));
}

#[test]
fn a_newcomer_can_write_the_example_check_it_and_run_its_recording_profile() {
    let dir = TempDir::new("newcomer-check");
    assert!(run_in(&dir.0, &["--write-example-config"]).status.success());

    // The recording is not there yet: the check says so and fails.
    let before = run_in(&dir.0, &["recording", "--check-config"]);
    assert_eq!(before.status.code(), Some(1), "{}", stdout(&before));
    assert!(stdout(&before).contains("PROBLEM") && stdout(&before).contains("cannot open recording.wav"), "{}", stdout(&before));
    assert!(stdout(&before).contains("Result: 1 problem found. Fix it before running."), "{}", stdout(&before));
    assert_eq!(snapshot(&dir.0).len(), 1, "the check must not make the database or anything else");

    // With the recording in place the check passes, and so does the run it promised.
    std::fs::copy(wav(CLIP), dir.0.join("recording.wav")).unwrap();
    let after = run_in(&dir.0, &["recording", "--check-config"]);
    assert_eq!(after.status.code(), Some(0), "{}", stdout(&after));
    assert!(stdout(&after).contains("Result: no problems found."), "{}", stdout(&after));
    assert_eq!(stderr(&after), "");
    let run = run_in(&dir.0, &["recording"]);
    assert!(run.status.success(), "{}", stderr(&run));
    assert!(dir.0.join("recording.db").is_file());
}

#[test]
fn the_check_shows_every_setting_and_where_each_value_came_from() {
    let dir = TempDir::new("check-settings");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\nlog_dir = {}\ncentre_freq = 1650\n", wav(CLIP), literal(&dir.0.join("logs"))));
    let output = run_cli(&["p", "--config", &config, "--check-config", "--frequency", "518"]);
    assert_eq!(output.status.code(), Some(0), "{}", stdout(&output));
    let text = stdout(&output);
    for doc in navwhisper_cli::config::SETTING_DOCS {
        assert!(text.contains(&format!("\n  {} ", doc.key)), "{} is not shown\n{text}", doc.key);
    }
    let row = |key: &str| text.lines().find(|l| l.trim_start().starts_with(key)).unwrap().to_string();
    assert!(row("centre_freq").contains("1650") && !row("centre_freq").contains("("), "{}", row("centre_freq"));
    assert!(row("frequency").contains("518") && row("frequency").ends_with("(command line)"), "{}", row("frequency"));
    assert!(row("loop_gain").ends_with("(default)"), "{}", row("loop_gain"));
    assert!(text.contains("tones: mark 1735 Hz, space 1565 Hz"), "{text}");
    assert!(flat(&text).contains("the folder will be made when decoding starts"), "{text}");
    assert!(!dir.0.join("logs").exists(), "the check must not make the log folder");
}

#[test]
fn the_check_warns_about_a_database_for_another_frequency_in_the_words_of_a_real_run() {
    let dir = TempDir::new("check-mismatch");
    let db = dir.0.join("navtex.db");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\ndb_file = {}\nquiet = true\n", wav(CLIP), literal(&db)));
    assert!(run_cli(&["p", "--config", &config, "--frequency", "490"]).status.success());
    let before = snapshot(&dir.0);

    let check = run_cli(&["p", "--config", &config, "--check-config", "--frequency", "518"]);
    assert_eq!(check.status.code(), Some(0), "warnings are not problems: {}", stdout(&check));
    assert!(stdout(&check).contains("Result: no problems found (1 warning)."), "{}", stdout(&check));
    assert_eq!(stderr(&check), "", "the report is on stdout");
    assert_eq!(snapshot(&dir.0), before, "the check changed something");

    // A real run gives the same warning, word for word.
    let real = run_cli(&["p", "--config", &config, "--frequency", "518"]);
    let said = stderr(&real);
    let warning = said.lines().find_map(|l| l.strip_prefix("warning: ")).expect("a warning from the real run").to_string();
    assert!(flat(&stdout(&check)).contains(&flat(&warning)), "check: {}\nreal: {warning}", stdout(&check));
}

#[test]
fn the_check_needs_no_profile_when_given_a_recording() {
    let output = run_cli(&["--wav", &wav(CLIP), "--check-config"]);
    assert_eq!(output.status.code(), Some(0), "{}", stdout(&output));
    let text = stdout(&output);
    assert!(text.starts_with("Settings file: none used"), "{text}");
    assert!(text.contains("can be read (48000 Hz)") && text.contains("the console only"), "{text}");
}

#[test]
fn the_check_keeps_warnings_in_its_report_and_mistakes_are_still_errors() {
    let dir = TempDir::new("check-warnings");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\nengine = 'python'\n", wav(CLIP)));
    let output = run_cli(&["p", "--config", &config, "--check-config"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(stderr(&output), "", "{}", stderr(&output));
    assert!(flat(&stdout(&output)).contains("'engine' is ignored"), "{}", stdout(&output));
    assert!(stdout(&output).contains("Result: no problems found (1 warning)."), "{}", stdout(&output));

    // A settings mistake is reported as it always is, with exit status 2 and no report.
    let bad = write_config(&dir, "mode = 'file'\nwav_file = 'x.wav'\nloop_gane = 1\n");
    let output = run_cli(&["p", "--config", &bad, "--check-config"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    assert!(stderr(&output).contains("unrecognized key 'loop_gane'"), "{}", stderr(&output));
    let unknown = run_cli(&["nosuch", "--config", &config, "--check-config"]);
    assert_eq!(unknown.status.code(), Some(2));
    assert!(stderr(&unknown).contains("no profile named 'nosuch'"), "{}", stderr(&unknown));
    // Nothing to check.
    assert_eq!(run_cli(&["--check-config"]).status.code(), Some(2));
}

#[test]
fn the_check_cannot_be_combined_with_the_level_meter() {
    let output = run_cli(&["--wav", &wav(CLIP), "--check-config", "--level"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    assert!(stderr(&output).contains("--check-config") && stderr(&output).contains("--level"), "{}", stderr(&output));
}

#[test]
fn a_bad_database_or_log_folder_is_a_problem_the_check_reports() {
    let dir = TempDir::new("check-problems");
    let not_a_db = dir.0.join("notes.db");
    std::fs::write(&not_a_db, "plain text that is certainly not a SQLite database, but long enough to look at").unwrap();
    let a_file = dir.0.join("logs");
    std::fs::write(&a_file, "x").unwrap();
    let config = write_config(
        &dir,
        &format!("mode = 'file'\nwav_file = '{}'\ndb_file = {}\nlog_dir = {}\n", wav(CLIP), literal(&not_a_db), literal(&a_file)),
    );
    let output = run_cli(&["p", "--config", &config, "--check-config"]);
    assert_eq!(output.status.code(), Some(1), "{}", stdout(&output));
    let text = flat(&stdout(&output));
    assert!(text.contains("is not a SQLite database"), "{text}");
    assert!(text.contains("is a file, not a folder"), "{text}");
    assert!(text.contains("Result: 2 problems found. Fix them before running."), "{text}");
}

// --- Help text and the hints in error messages ---------------------------------------

/// The text that follows each occurrence of `marker`, up to the first character
/// that is not a lower-case letter, as the words that name things.
fn words_after(text: &str, marker: &str) -> Vec<String> {
    text.match_indices(marker)
        .map(|(at, _)| text[at + marker.len()..].chars().take_while(|c| c.is_ascii_lowercase()).collect::<String>())
        .filter(|word| !word.is_empty())
        .collect()
}

#[test]
fn the_help_groups_the_options_and_gives_a_getting_started_block() {
    let help = stdout(&run_cli(&["--help"]));
    for heading in ["Settings:", "Output:", "Setup and checks:", "Getting started:", "More examples:"] {
        assert!(help.lines().any(|l| l == heading), "no heading {heading:?}\n{help}");
    }
    // The first run, in the order a newcomer needs it.
    let started: Vec<&str> = help.lines().skip_while(|l| *l != "Getting started:").skip(1).take_while(|l| !l.is_empty()).collect();
    let commands: Vec<String> = started.iter().map(|l| l.split("  ").find(|p| !p.trim().is_empty()).unwrap().trim().to_string()).collect();
    assert_eq!(
        commands,
        [
            "navwhisper --write-example-config",
            "navwhisper --list-devices",
            "navwhisper live --check-config",
            "navwhisper live --level",
            "navwhisper live"
        ]
    );
    assert!(!help.contains("Python"), "{help}");
    // The part after the option table is wrapped by hand, so it must fit a narrow console.
    for line in help.lines().skip_while(|l| *l != "Getting started:") {
        assert!(line.len() <= 78, "{} columns: {line}", line.len());
    }
}

#[test]
fn the_new_here_line_comes_first_in_the_help_and_is_said_once() {
    let help = stdout(&run_cli(&["--help"]));
    let lines: Vec<&str> = help.lines().collect();
    let new_here = lines.iter().position(|l| l.starts_with("New here? Run `navwhisper --guide start`")).expect("the New here line");
    let usage = lines.iter().position(|l| l.starts_with("Usage:")).expect("the usage line");
    let first_option = lines.iter().position(|l| l.trim_start().starts_with("-h, --help")).expect("an option");
    assert!(new_here < usage && usage < first_option, "{help}");
    assert!(new_here <= 3, "it must be among the first lines: {help}");
    assert_eq!(help.matches("New here?").count(), 1, "{help}");
    assert!(lines[new_here + 1].starts_with("`navwhisper --guide` for the list of help topics."), "{help}");
    // The paragraph is wrapped by hand, so it must fit a narrow console.
    assert!(lines[new_here].len() <= 78 && lines[new_here + 1].len() <= 78, "{help}");
}

#[test]
fn the_options_are_each_described_on_one_short_line() {
    let help = stdout(&run_cli(&["--help"]));
    for line in help.lines().filter(|l| l.trim_start().starts_with("--") || l.trim_start().starts_with("-q")) {
        assert!(line.len() <= 130, "{} columns, shorten it: {line}", line.len());
    }
}

#[test]
fn every_option_and_guide_topic_the_messages_and_texts_point_to_exists() {
    let sources = [
        include_str!("../src/main.rs"),
        include_str!("../src/config.rs"),
        include_str!("../src/audio.rs"),
        include_str!("../src/check.rs"),
        include_str!("../src/example.rs"),
        include_str!("../src/wav.rs"),
        include_str!("../src/runinfo.rs"),
        include_str!("../src/level.rs"),
        include_str!("../src/overrun.rs"),
        include_str!("../src/guide.rs"),
        include_str!("../guide/start.txt"),
        include_str!("../guide/audio.txt"),
        include_str!("../guide/output.txt"),
        include_str!("../guide/frequencies.txt"),
        include_str!("../guide/troubleshooting.txt"),
    ];
    let mut known = long_options(&stdout(&run_cli(&["--help"])));
    known.insert("--help".to_string());
    known.insert("--version".to_string());
    let mut topics = std::collections::BTreeSet::new();
    for source in sources {
        for option in long_options(source) {
            assert!(known.contains(&option), "{option} is named in a message or text but is not an option");
        }
        topics.extend(words_after(source, "--guide "));
    }
    assert!(topics.len() >= 4, "{topics:?}");
    for topic in &topics {
        let output = run_cli(&["--guide", topic]);
        assert!(output.status.success(), "--guide {topic} is named in a message or text but does not work");
    }
}

#[test]
fn a_mistake_in_the_settings_is_one_plain_line_without_the_usage_block() {
    // write_config always writes navtex.toml, so each file needs a folder of its own.
    let (good_dir, typo_dir, quiet_dir) = (TempDir::new("plain-good"), TempDir::new("plain-typo"), TempDir::new("plain-quiet"));
    let good = write_config(&good_dir, &format!("mode = 'file'\nwav_file = '{}'\n", wav(CLIP)));
    let typo = write_config(&typo_dir, &format!("mode = 'file'\nwav_file = '{}'\ndevise = 1\n", wav(CLIP)));
    let quiet = write_config(&quiet_dir, &format!("mode = 'file'\nwav_file = '{}'\nquiet = true\n", wav(CLIP)));
    let level_quiet_dir = TempDir::new("plain-level");
    let level_quiet = write_config(
        &level_quiet_dir,
        &format!("mode = 'file'\nwav_file = '{}'\nquiet = true\ndb_file = {}\n", wav(CLIP), literal(&level_quiet_dir.0.join("a.db"))),
    );
    for (args, expect) in [
        (vec!["p", "--config", typo.as_str()], "unrecognized key 'devise'"),
        (vec!["nosuch", "--config", good.as_str()], "no profile named 'nosuch'"),
        (vec!["p", "--config", quiet.as_str()], "quiet = true needs log_dir or db_file"),
        (vec!["p", "--config", level_quiet.as_str(), "--level"], "cannot be used with quiet"),
        (vec!["--guide", "nosuchtopic"], "nosuchtopic"),
        (vec!["p", "--config", "does-not-exist.toml"], "config file not found"),
    ] {
        let output = run_cli(&args);
        let text = stderr(&output);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {text}");
        assert_eq!(stdout(&output), "", "{args:?}");
        assert!(text.starts_with("error: ") && text.contains(expect), "{args:?}: {text}");
        assert!(!text.contains("Usage:") && !text.contains("--help"), "{args:?}: {text}");
    }
}

#[test]
fn a_real_mistake_on_the_command_line_keeps_the_usage_block_and_points_to_the_start_topic() {
    let text = stderr(&run_cli(&[]));
    assert!(text.contains("give a profile name, or --wav FILE. New here? Run: navwhisper --guide start"), "{text}");
    assert!(text.contains("Usage:"), "{text}");
    assert_eq!(run_cli(&[]).status.code(), Some(2));
    // An option that does not exist is clap's own message, usage and all.
    let output = run_cli(&["--bogus"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("Usage:"));
}

#[test]
fn the_command_a_missing_settings_file_suggests_really_makes_one() {
    let dir = TempDir::new("missing-config-hint");
    let missing = run_in(&dir.0, &["live"]);
    assert_eq!(missing.status.code(), Some(2));
    let text = stderr(&missing);
    let command = text.split("run: ").nth(1).expect("a command to run").trim().to_string();
    assert_eq!(command, "navwhisper --write-example-config");
    let args: Vec<&str> = command.split_whitespace().skip(1).collect();
    let made = run_in(&dir.0, &args);
    assert!(made.status.success(), "{}", stderr(&made));
    assert!(dir.0.join("navtex.toml").is_file());

    // With a name of the user's own, the command carries the name.
    let named = run_in(&dir.0, &["live", "--config", "mine.toml"]);
    let text = stderr(&named);
    let command = text.split("run: ").nth(1).expect("a command to run").trim().to_string();
    assert_eq!(command, "navwhisper --write-example-config mine.toml");
    let args: Vec<&str> = command.split_whitespace().skip(1).collect();
    assert!(run_in(&dir.0, &args).status.success());
    assert!(dir.0.join("mine.toml").is_file());
}

#[test]
fn the_two_commonest_slips_in_a_settings_file_get_a_hint_that_fixes_them() {
    let dir = TempDir::new("toml-hints");
    let backslash = write_config(&dir, "mode = \"file\"\nwav_file = 'x.wav'\nlog_dir = \"C:\\logs\"\n");
    let output = run_cli(&["p", "--config", &backslash]);
    assert_eq!(output.status.code(), Some(2));
    let text = stderr(&output);
    assert!(text.contains("could not parse") && text.contains("Hint: in a double-quoted text a backslash starts an escape"), "{text}");
    assert!(text.contains("log_dir = 'C:\\logs'") && text.contains("See: navwhisper --guide settings"), "{text}");

    // The fix the hint shows works.
    let fixed = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\nlog_dir = 'C:\\logs'\n", wav(CLIP)));
    assert!(run_cli(&["p", "--config", &fixed, "--check-config"]).status.success());

    let unquoted = write_config(&dir, "mode = file\n");
    let text = stderr(&run_cli(&["p", "--config", &unquoted]));
    assert!(text.contains("Hint: text values go in quotes, for example mode = \"live\""), "{text}");
}

#[test]
fn a_mistyped_setting_name_is_corrected_and_one_that_is_nowhere_near_lists_the_valid_ones() {
    let dir = TempDir::new("key-hints");
    let near = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\ndevise = 1\n", wav(CLIP)));
    let text = stderr(&run_cli(&["p", "--config", &near]));
    assert!(text.contains("unrecognized key 'devise'. Did you mean 'device'?"), "{text}");
    assert!(!text.contains("Valid keys"), "{text}");
    assert!(text.contains("navwhisper --guide settings"), "{text}");

    let far = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\nbandwidth = 1\n", wav(CLIP)));
    let text = stderr(&run_cli(&["p", "--config", &far]));
    assert!(text.contains("unrecognized key 'bandwidth'. Valid keys: ") && text.contains("centre_freq"), "{text}");
    assert!(text.contains("navwhisper --guide settings"), "{text}");

    // The correction really is a setting that works.
    let fixed = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\nquiet = false\n", wav(CLIP)));
    assert!(run_cli(&["p", "--config", &fixed, "--check-config"]).status.success());
}

#[test]
fn a_recording_given_with_the_getting_started_commands_works() {
    // The "More examples" in the help: the recording, and the topic list.
    let dir = TempDir::new("help-examples");
    std::fs::copy(wav(CLIP), dir.0.join("recording.wav")).unwrap();
    assert!(run_in(&dir.0, &["--wav", "recording.wav"]).status.success());
    assert!(run_in(&dir.0, &["--guide"]).status.success());
    assert!(run_in(&dir.0, &["--write-example-config"]).status.success());
}

#[test]
fn the_idle_test_is_on_by_default_and_the_option_and_setting_switch_it_off() {
    let default = stdout(&run_cli(&["--wav", &wav(CLIP)]));
    let on = stdout(&run_cli(&["--wav", &wav(CLIP), "--idle-test"]));
    let off = stdout(&run_cli(&["--wav", &wav(CLIP), "--no-idle-test"]));
    assert_eq!(default, on);
    assert_ne!(default, off, "the idle test should change this noisy clip");
    assert!(off.len() > default.len(), "the idle test only removes characters");
    let dir = TempDir::new("idle");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\nidle_test = false\n", wav(CLIP)));
    assert_eq!(stdout(&run_cli(&["p", "--config", &config])), off);
    assert!(!run_cli(&["--wav", &wav(CLIP), "--idle-test", "--no-idle-test"]).status.success());
}

#[test]
fn the_version_is_the_first_line_printed_and_matches_dash_dash_version() {
    let output = run_cli(&["--wav", &wav(CLIP), "--min-quality", "0"]);
    let raw = String::from_utf8(output.stdout).unwrap();
    assert!(raw.starts_with(&format!("NavWhisper {}\nDecoding file: ", env!("CARGO_PKG_VERSION"))), "{raw}");
    let version = run_cli(&["--version"]);
    assert_eq!(stdout(&version).trim(), format!("navwhisper {}", env!("CARGO_PKG_VERSION")));
    // A quiet run prints nothing, the version line included.
    let dir = TempDir::new("verquiet");
    let db = dir.0.join("v.db");
    let config = write_config(&dir, &format!("mode = 'file'\nwav_file = '{}'\ndb_file = {}\nquiet = true\n", wav(CLIP), literal(&db)));
    let quiet = run_cli(&["p", "--config", &config]);
    assert!(quiet.status.success(), "{}", stderr(&quiet));
    assert_eq!(String::from_utf8(quiet.stdout).unwrap(), "");
}

#[test]
fn the_quality_gate_removes_text_by_default_and_min_quality_zero_turns_it_off() {
    let gated = stdout(&run_cli(&["--wav", &wav(CLIP), "--no-idle-test", "--min-quality", "12:8"]));
    let default = stdout(&run_cli_as_given(&["--wav", &wav("scen_weak"), "--no-idle-test"]));
    let ungated = stdout(&run_cli(&["--wav", &wav("scen_weak"), "--no-idle-test", "--min-quality", "0"]));
    assert!(gated.len() < stdout(&run_cli(&["--wav", &wav(CLIP), "--no-idle-test"])).len(), "12:8 should cut this noisy clip");
    assert!(default.len() < ungated.len(), "the default gate should cut a weak recording");
    // The same numbers from a profile give the same text as the option.
    let dir = TempDir::new("gate");
    std::fs::write(
        dir.0.join("g.toml"),
        format!("[p]\nmode = 'file'\nwav_file = '{}'\nidle_test = false\nmin_quality = 12\nmin_quality_hold = 8\n", wav("scen_weak")),
    )
    .unwrap();
    let from_profile = stdout(&run_cli_as_given(&["p", "--config", dir.0.join("g.toml").to_str().unwrap()]));
    assert_eq!(from_profile.replace(&format!("Decoding file: {}\n", wav("scen_weak")), ""), default.replace(&format!("Decoding file: {}\n", wav("scen_weak")), ""));
}

#[test]
fn bad_quality_gate_numbers_are_settings_errors() {
    for (arg, want) in [
        ("100", "must be between 0 and 99"),
        ("12:13", "cannot be above"),
        ("x", "not a whole number"),
        ("12:-1", "must be between 0 and 99"),
    ] {
        let output = run_cli(&["--wav", &wav(CLIP), "--min-quality", arg]);
        assert_eq!(output.status.code(), Some(2), "{arg}");
        assert!(stderr(&output).contains(want), "{arg}: {}", stderr(&output));
    }
}
