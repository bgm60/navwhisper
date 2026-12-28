//! The built-in guide: `navwhisper --guide [TOPIC]`.
//!
//! The guide is plain text built into the program, so it works offline and is
//! always the guide for the version that is running. The text is ASCII only
//! and at most [`WIDTH`] columns wide, so it reads cleanly in a narrow
//! console on any system.
//!
//! Most topics are text files in the `guide` folder. The `settings` topic is
//! made from [`config::SETTING_DOCS`], the table that sits next to the list of
//! keys the settings file accepts, so the guide cannot drift from the program.

use crate::config::{Profile, SETTING_DOCS};

/// The widest line the guide prints.
pub const WIDTH: usize = 78;

/// One help topic. `body` is `None` for a topic that is listed but not
/// written yet.
pub struct Topic {
    pub name: &'static str,
    pub summary: &'static str,
    pub body: Option<fn() -> String>,
}

/// The topics, in the order they are listed.
pub const TOPICS: &[Topic] = &[
    Topic { name: "start", summary: "First steps, from a recording to live logging", body: Some(start) },
    Topic {
        name: "settings",
        summary: "Every setting, and the command-line options",
        body: Some(settings),
    },
    Topic { name: "audio", summary: "Choosing and checking the audio input", body: Some(audio) },
    Topic { name: "output", summary: "What is written: console, logs, database", body: Some(output) },
    Topic { name: "frequencies", summary: "The NAVTEX frequencies and the label", body: Some(frequencies) },
    Topic { name: "troubleshooting", summary: "When something does not work", body: Some(troubleshooting) },
];

/// What `--guide` with no topic prints.
pub fn list() -> String {
    list_of(TOPICS)
}

fn list_of(topics: &[Topic]) -> String {
    let mut out = String::from("NAVWHISPER GUIDE\n\n");
    out.push_str("  navwhisper --guide TOPIC    show one topic\n");
    out.push_str("  navwhisper --guide all      show every topic that is written\n\n");
    out.push_str("To read a long topic one page at a time, add | more, for example:\n");
    out.push_str("  navwhisper --guide start | more\n\n");
    out.push_str("Topics:\n");
    let width = topics.iter().map(|t| t.name.len()).max().unwrap_or(0);
    for topic in topics {
        let soon = if topic.body.is_none() { " (coming soon)" } else { "" };
        out.push_str(&format!("  {:<width$}  {}{soon}\n", topic.name, topic.summary));
    }
    out
}

/// The text of the topic called `name`, or of all written topics for `all`.
///
/// The name is not case-sensitive, and the start of a name is enough if it
/// fits one topic only. An unknown or ambiguous name is an error that lists
/// the topics. A topic that is listed but not written says so.
pub fn text(name: &str) -> Result<String, String> {
    text_in(TOPICS, name)
}

fn text_in(topics: &[Topic], name: &str) -> Result<String, String> {
    let wanted = name.trim().to_ascii_lowercase();
    if wanted == "all" {
        let parts: Vec<String> = topics.iter().filter_map(|t| t.body.map(|body| body())).collect();
        return Ok(parts.join("\n\n"));
    }
    let names = || topics.iter().map(|t| t.name).collect::<Vec<_>>().join(", ");
    let exact = topics.iter().find(|t| t.name == wanted);
    let matches: Vec<&Topic> = topics.iter().filter(|t| !wanted.is_empty() && t.name.starts_with(&wanted)).collect();
    let topic = match (exact, matches.as_slice()) {
        (Some(topic), _) => topic,
        (None, [only]) => only,
        (None, []) => return Err(format!("there is no guide topic called '{name}'. The topics are: {}, all", names())),
        (None, many) => {
            let options: Vec<&str> = many.iter().map(|t| t.name).collect();
            return Err(format!("'{name}' could mean {}: give more of the name", options.join(" or ")));
        }
    };
    match topic.body {
        Some(body) => Ok(body()),
        None => Ok(format!("The '{}' topic has not been written yet.\n", topic.name)),
    }
}

fn start() -> String {
    include_str!("../guide/start.txt").to_string()
}

fn audio() -> String {
    include_str!("../guide/audio.txt").to_string()
}

fn output() -> String {
    include_str!("../guide/output.txt").to_string()
}

fn frequencies() -> String {
    include_str!("../guide/frequencies.txt").to_string()
}

fn troubleshooting() -> String {
    include_str!("../guide/troubleshooting.txt").to_string()
}

/// The `settings` topic: the settings file, then every key, then the options.
fn settings() -> String {
    let mut out = String::from("SETTINGS\n\n");
    out.push_str(&wrap(
        "Live decoding is controlled by a settings file, named navtex.toml in the folder you run \
         NavWhisper from unless you name another with --config. The file is divided into profiles, \
         each a [section] with a name of your choice, and you choose one when you run NavWhisper: \
         navwhisper live. A setting you leave out takes its default. Put text in quotes, and use \
         single quotes for Windows paths so the backslashes are left alone.",
        0,
    ));
    out.push_str("\n\nSETTINGS IN A PROFILE\n");
    let defaults = Profile::default();
    for doc in SETTING_DOCS {
        out.push_str(&format!("\n  {}  ({}; default {})\n", doc.key, doc.kind, (doc.default)(&defaults)));
        out.push_str(&wrap(doc.meaning, 6));
        out.push('\n');
    }

    out.push_str("\n\nCOMMAND-LINE OPTIONS THAT CHANGE A PROFILE\n\n");
    out.push_str(&wrap("These win over the profile when both are given.", 0));
    out.push('\n');
    for (option, meaning) in [
        ("--wav FILE", "Decode this recording. This sets mode = \"file\", and with no profile name the defaults are used."),
        ("--frequency KHZ", "Label the logs with this frequency, as frequency does."),
        ("--bandpass", "Filter the audio to 400 Hz around centre_freq before decoding, as bandpass = true does."),
        ("--no-bandpass", "Decode the audio as it is, even if the profile says bandpass = true."),
        ("--strict-cr-lf", "Show a CR or LF without its partner as a space, as strict_cr_lf = true does (the default)."),
        ("--no-strict-cr-lf", "End a line at every CR or LF, as strict_cr_lf = false does."),
        ("--idle-test", "Print nothing for a damaged idle pair, as idle_test = true does (the default)."),
        ("--no-idle-test", "Print something for a damaged idle pair (the older rule), as idle_test = false does."),
        ("--min-quality N[:M]", "Print nothing while the signal quality is poor, as min_quality and min_quality_hold do (default 12:8). 0 prints everything."),
        ("--quiet, -q", "Print nothing on the console, as quiet = true does."),
        ("--no-quiet", "Print messages and text even if the profile says quiet = true."),
    ] {
        out.push_str(&format!("\n  {option}\n"));
        out.push_str(&wrap(meaning, 6));
        out.push('\n');
    }

    out.push_str("\n\nOTHER COMMAND-LINE OPTIONS\n");
    for (option, meaning) in [
        ("--config PATH", "The settings file to read. The default is navtex.toml."),
        (
            "--write-example-config [FILE]",
            "Write an example settings file, by default navtex.toml in the current folder, and exit. An \
             existing file is never replaced.",
        ),
        (
            "--check-config",
            "Show the settings that a profile resolves to, and check that what they need is there (the \
             recording, the sound input, the log folder, the database), then exit. Use it as: navwhisper \
             live --check-config. Nothing is opened for audio and nothing is written or changed.",
        ),
        ("--level", "Show an input level meter and the signal quality instead of decoding. Nothing is logged."),
        ("--list-devices", "List the sound inputs, numbered, and exit."),
        ("--guide [TOPIC]", "Show this guide."),
        ("--help, -h", "List the command-line options and exit."),
        ("--version, -V", "Show the program's version and exit."),
    ] {
        out.push_str(&format!("\n  {option}\n"));
        out.push_str(&wrap(meaning, 6));
        out.push('\n');
    }

    out.push_str("\n\nSETTINGS FILES FROM THE PYTHON PROGRAM\n\n");
    out.push_str(&wrap(
        "An existing navtex.toml from the Python program works as it is. Its settings for the old \
         character and parity locks are ignored, with a warning. mark_freq and space_freq are no longer \
         used: set centre_freq and tones_inverted instead. signal_strength_window is now called \
         signal_quality_window, and the old name still works with a warning. Settings that ask for \
         something NavWhisper does not do are refused: any window_type other than \"hamming\". \
         sample_rate now sets the rate of the sound input (live mode only).",
        0,
    ));
    out.push('\n');
    out
}

/// Wraps `text` to [`WIDTH`] columns, every line indented by `indent` spaces.
/// A word longer than a line stays whole on a line of its own.
pub fn wrap(text: &str, indent: usize) -> String {
    let pad = " ".repeat(indent);
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() && indent + line.len() + 1 + word.len() > WIDTH {
            lines.push(format!("{pad}{line}"));
            line.clear();
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        lines.push(format!("{pad}{line}"));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written() -> Vec<(&'static str, String)> {
        TOPICS.iter().filter_map(|t| t.body.map(|body| (t.name, body()))).collect()
    }

    // --- The text itself ---------------------------------------------------

    #[test]
    fn every_topic_is_plain_ascii_that_fits_a_narrow_console() {
        let mut everything = written();
        everything.push(("list", list()));
        for (name, text) in everything {
            assert!(text.is_ascii(), "{name}: not ASCII");
            assert!(!text.contains('\t') && !text.contains('\r'), "{name}: tab or carriage return");
            for (n, line) in text.lines().enumerate() {
                assert!(line.len() <= WIDTH, "{name} line {}: {} columns: {line}", n + 1, line.len());
                assert_eq!(line, line.trim_end(), "{name} line {}: trailing space", n + 1);
            }
        }
    }

    #[test]
    fn the_settings_topic_lists_every_setting_with_its_real_default() {
        let text = settings();
        for doc in SETTING_DOCS {
            assert!(text.contains(&format!("\n  {}  (", doc.key)), "missing {}", doc.key);
        }
        for expected in [
            "centre_freq  (number; default 1700.0)",
            "loop_gain  (number; default 0.05)",
            "signal_quality_window  (number; default 100)",
            "sample_rate  (number; default 48000)",
            "mode  (\"live\" or \"file\"; default \"live\")",
            "quiet  (true or false; default false)",
        ] {
            assert!(text.contains(expected), "missing: {expected}");
        }
    }

    #[test]
    fn the_settings_topic_describes_every_option_the_program_has() {
        let text = settings();
        for option in
            ["--wav", "--frequency", "--bandpass", "--no-bandpass", "--strict-cr-lf", "--no-strict-cr-lf", "--quiet", "--no-quiet", "--config", "--level", "--list-devices", "--guide", "--help", "--version"]
        {
            assert!(text.contains(option), "missing {option}");
        }
    }

    #[test]
    fn the_settings_profile_in_the_start_topic_loads_cleanly() {
        let text = start();
        let block: Vec<&str> = text
            .lines()
            .skip_while(|l| l.trim() != "[live]")
            .take_while(|l| !l.trim().is_empty())
            .collect();
        assert!(block.len() >= 5, "the example profile was not found: {block:?}");
        let toml: String = block.iter().map(|l| format!("{}\n", l.trim_start())).collect();
        let loaded = crate::config::parse_profile(&toml, "guide", "live").unwrap_or_else(|e| panic!("{e}\n{toml}"));
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        assert_eq!(loaded.profile.frequency_khz, Some(518.0));
    }

    #[test]
    fn every_setting_the_start_topic_explains_is_a_real_setting() {
        let text = start();
        let described: Vec<&str> = text
            .lines()
            .skip_while(|l| !l.starts_with("device "))
            .take_while(|l| !l.trim().is_empty())
            .filter(|l| !l.starts_with(' '))
            .filter_map(|l| l.split_whitespace().next())
            .collect();
        assert_eq!(described, ["device", "log_dir", "db_file", "frequency"]);
        for key in described {
            assert!(SETTING_DOCS.iter().any(|d| d.key == key), "{key} is not a setting");
        }
    }

    // --- Finding a topic ---------------------------------------------------

    #[test]
    fn a_topic_is_found_by_name_ignoring_case_and_by_a_unique_start() {
        let start = text("start").unwrap();
        assert!(start.starts_with("GETTING STARTED"));
        assert_eq!(text("START").unwrap(), start);
        assert_eq!(text("  Start ").unwrap(), start);
        assert_eq!(text("sett").unwrap(), text("settings").unwrap());
        assert!(text("settings").unwrap().starts_with("SETTINGS"));
    }

    #[test]
    fn an_unknown_or_ambiguous_name_is_an_error_that_helps() {
        let unknown = text("nonsense").unwrap_err();
        assert!(unknown.contains("no guide topic called 'nonsense'"), "{unknown}");
        for name in ["start", "settings", "audio", "output", "frequencies", "troubleshooting", "all"] {
            assert!(unknown.contains(name), "{unknown}");
        }
        // 's' starts both "start" and "settings".
        let ambiguous = text("s").unwrap_err();
        assert!(ambiguous.contains("start or settings"), "{ambiguous}");
        assert!(text("").is_err(), "an empty name is not a topic");
    }

    #[test]
    fn a_topic_that_is_not_written_yet_says_so() {
        let topics = [
            Topic { name: "done", summary: "A written one", body: Some(start) },
            Topic { name: "later", summary: "Not yet", body: None },
        ];
        assert_eq!(text_in(&topics, "later").unwrap(), "The 'later' topic has not been written yet.\n");
        assert!(list_of(&topics).contains("later  Not yet (coming soon)"));
        assert!(!list_of(&topics).contains("done  A written one (coming soon)"));
        assert!(!text_in(&topics, "all").unwrap().contains("not been written"));
    }

    #[test]
    fn every_listed_topic_is_written() {
        assert!(TOPICS.iter().all(|t| t.body.is_some()));
        assert!(!list().contains("coming soon"));
    }

    #[test]
    fn all_gives_every_written_topic_and_the_list_names_them_all() {
        let all = text("all").unwrap();
        for (_, body) in written() {
            assert!(all.contains(&body));
        }
        let list = list();
        for topic in TOPICS {
            assert!(list.contains(topic.name) && list.contains(topic.summary), "{}", topic.name);
        }
    }

    // --- Wrapping ----------------------------------------------------------

    #[test]
    fn wrapping_keeps_to_the_width_and_the_indent_and_loses_no_words() {
        let text = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau \
                    upsilon phi chi psi omega alpha beta gamma delta epsilon zeta eta theta";
        for indent in [0, 6] {
            let wrapped = wrap(text, indent);
            for line in wrapped.lines() {
                assert!(line.len() <= WIDTH, "{line}");
                assert!(line.starts_with(&" ".repeat(indent)) && !line[indent..].starts_with(' '));
            }
            let words: Vec<&str> = wrapped.split_whitespace().collect();
            assert_eq!(words, text.split_whitespace().collect::<Vec<_>>());
        }
        assert!(wrap(text, 0).lines().count() > 1);
    }

    #[test]
    fn wrapping_edge_cases() {
        assert_eq!(wrap("", 4), "");
        assert_eq!(wrap("   ", 4), "");
        assert_eq!(wrap("one", 3), "   one");
        let long = "x".repeat(100);
        assert_eq!(wrap(&format!("a {long} b"), 0), format!("a\n{long}\nb"));
    }
}
