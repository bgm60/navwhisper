//! The NAVTEX decoder command-line program.
//!
//! It decodes a WAV recording or live audio from a sound device. Settings come
//! from a profile in a TOML file and/or the command line, and the text goes to
//! the console, a text log and a database as the profile says.

use clap::error::ErrorKind;
use clap::{CommandFactory, Parser};
use navwhisper_cli::audio::{self, LiveSource};
use navwhisper_cli::check;
use navwhisper_cli::config::{self, Mode, Profile};
use navwhisper_cli::console::ConsoleSink;
use navwhisper_cli::example;
use navwhisper_cli::guide;
use navwhisper_cli::level::run_level;
use navwhisper_cli::lines::{LineAssembler, LineSink};
use navwhisper_cli::pipeline::Pipeline;
use navwhisper_cli::run::run;
use navwhisper_cli::runinfo::{self, RunInfo};
use navwhisper_cli::source::AudioSource;
use navwhisper_cli::sqlitelog::SqliteLogSink;
use navwhisper_cli::textlog::TextLogSink;
use navwhisper_cli::wav::WavSource;
use navwhisper_core::frontend::FrontEndConfig;
use navwhisper_core::params::SoftLockParams;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

const AFTER_HELP: &str = "\
Getting started:
  navwhisper --write-example-config   write navtex.toml, the settings file
  navwhisper --list-devices           find the number of your sound input
  navwhisper live --check-config      check the settings and what they need
  navwhisper live --level             watch the input level (nothing logged)
  navwhisper live                     decode and log

More examples:
  navwhisper --wav recording.wav      decode a recording to the console
  navwhisper live --frequency 490     label this run's logs 490 kHz
  navwhisper --guide                  list the help topics

Settings come from a named profile (a [section]) in a TOML file. Options
given here override the profile.

Exit status: 0 on success; 1 if the audio or an output could not be read or
written (a recording that ends early is decoded as far as it goes, then
reported) or the audio input fails; 2 for a mistake on the command line or in
the settings. Ctrl+C stops decoding cleanly (exit status 0).";

/// Shown straight after the one-line description, above the usage line, so that
/// it is the first thing a newcomer reads.
const BEFORE_HELP: &str = "\
New here? Run `navwhisper --guide start` for a step-by-step introduction, or
`navwhisper --guide` for the list of help topics.";

/// Decodes NAVTEX (SITOR-B, 100 baud FSK) transmissions.
#[derive(Parser)]
#[command(name = "navwhisper", version, before_help = BEFORE_HELP, after_help = AFTER_HELP)]
struct Cli {
    /// Name of the profile (a [section]) to use from the settings file
    profile: Option<String>,

    /// The settings file
    #[arg(long, value_name = "PATH", default_value = "navtex.toml", help_heading = "Settings")]
    config: String,

    /// Decode a WAV recording instead of live audio
    #[arg(long, value_name = "FILE", help_heading = "Settings")]
    wav: Option<String>,

    /// Label the logs with the radio frequency in kHz, for example 518 (a
    /// label only: nothing is tuned)
    #[arg(long, value_name = "KHZ", help_heading = "Settings")]
    frequency: Option<f64>,

    /// Filter the audio to 400 Hz around centre_freq before decoding, as
    /// bandpass = true does
    #[arg(long, conflicts_with = "no_bandpass", help_heading = "Settings")]
    bandpass: bool,

    /// Decode the audio as it is, even if the profile says bandpass = true
    #[arg(long, help_heading = "Settings")]
    no_bandpass: bool,

    /// Show a CR or LF without its partner as a space, as strict_cr_lf = true
    /// does (the default)
    #[arg(long, conflicts_with = "no_strict_cr_lf", help_heading = "Settings")]
    strict_cr_lf: bool,

    /// End a line at every CR or LF, as strict_cr_lf = false does
    #[arg(long, help_heading = "Settings")]
    no_strict_cr_lf: bool,

    /// Treat a damaged idle pair as idle, as idle_test = true does (the default)
    #[arg(long, conflicts_with = "no_idle_test", help_heading = "Settings")]
    idle_test: bool,

    /// Print something for a damaged idle pair (the older rule), as idle_test = false does
    #[arg(long, help_heading = "Settings")]
    no_idle_test: bool,

    /// Hide text while the signal quality is poor: N or N:M (default 12:8; 0 = off)
    #[arg(long, value_name = "N[:M]", help_heading = "Settings")]
    min_quality: Option<String>,

    /// Print nothing on the console (needs log_dir or db_file)
    #[arg(short, long, conflicts_with = "no_quiet", help_heading = "Output")]
    quiet: bool,

    /// Print on the console even if the profile says quiet = true
    #[arg(long, help_heading = "Output")]
    no_quiet: bool,

    /// Write an example settings file (default navtex.toml); never replaces
    /// a file
    #[arg(long, value_name = "FILE", num_args = 0..=1, default_missing_value = example::DEFAULT_NAME, help_heading = "Setup and checks")]
    write_example_config: Option<String>,

    /// List the audio inputs; their numbers are what device = N means
    #[arg(long, help_heading = "Setup and checks")]
    list_devices: bool,

    /// Show the settings in use and check what they need; changes nothing
    #[arg(long, conflicts_with = "level", help_heading = "Setup and checks")]
    check_config: bool,

    /// Show an input-level meter instead of decoding; nothing is logged
    #[arg(long, help_heading = "Setup and checks")]
    level: bool,

    /// Show the built-in guide: no topic lists them (try --guide start)
    #[arg(long, value_name = "TOPIC", num_args = 0..=1, default_missing_value = "", help_heading = "Setup and checks")]
    guide: Option<String>,
}

/// Reports a mistake in the settings (or an option that cannot be used as
/// asked) and exits with status 2. It is one plain line: the usage text that
/// clap adds to a command-line mistake is no help with a settings file.
fn settings_error(message: impl std::fmt::Display) -> ! {
    eprintln!("error: {message}");
    std::process::exit(2)
}

/// Reads `--min-quality`: `START` or `START:HOLD`. With only a start level
/// the hold level is the one already set, or the start level if that is
/// higher.
fn parse_min_quality(text: &str, current_hold: i64) -> Result<(i64, i64), String> {
    let number = |part: &str| part.trim().parse::<i64>().map_err(|_| format!("'{part}' is not a whole number"));
    match text.split_once(':') {
        Some((start, hold)) => Ok((number(start)?, number(hold)?)),
        None => {
            let start = number(text)?;
            Ok((start, current_hold.min(start)))
        }
    }
}

/// The settings to use, and where they came from.
struct Resolved {
    profile: Profile,
    /// Warnings found while loading the profile. Printed at once on a normal
    /// run; `--check-config` keeps them for its report.
    warnings: Vec<String>,
    /// The settings the file gave a value to.
    set_keys: Vec<String>,
    /// The settings the command line changed.
    overridden: Vec<&'static str>,
}

/// The settings to use: profile first, then the command-line options on top.
fn resolve(cli: &Cli) -> Resolved {
    let mut warnings = Vec::new();
    let mut set_keys = Vec::new();
    // A warning is shown as soon as it is found, except for --check-config,
    // which gathers them into its report.
    let warn = |text: String, warnings: &mut Vec<String>| {
        if cli.check_config {
            warnings.push(text);
        } else {
            eprintln!("warning: {text}");
        }
    };
    let mut profile = match &cli.profile {
        Some(name) => match config::load_profile(&cli.config, name) {
            Ok(loaded) => {
                for text in loaded.warnings {
                    warn(text, &mut warnings);
                }
                set_keys = loaded.set_keys;
                loaded.profile
            }
            Err(error) => settings_error(error),
        },
        None if cli.wav.is_some() => Profile::default(),
        None => Cli::command()
            .error(ErrorKind::MissingRequiredArgument, "give a profile name, or --wav FILE. New here? Run: navwhisper --guide start")
            .exit(),
    };
    let mut overridden = Vec::new();
    if let Some(path) = &cli.wav {
        profile.mode = Mode::File;
        profile.wav_file = Some(path.clone());
        overridden.extend(["mode", "wav_file"]);
    }
    if let Some(frequency) = cli.frequency {
        profile.frequency_khz = Some(frequency);
        overridden.push("frequency");
    }
    if cli.bandpass {
        profile.bandpass = true;
        overridden.push("bandpass");
    }
    if cli.no_bandpass {
        profile.bandpass = false;
        overridden.push("bandpass");
    }
    if cli.strict_cr_lf {
        profile.strict_cr_lf = true;
        overridden.push("strict_cr_lf");
    }
    if cli.no_strict_cr_lf {
        profile.strict_cr_lf = false;
        overridden.push("strict_cr_lf");
    }
    if cli.idle_test {
        profile.idle_test = true;
        overridden.push("idle_test");
    }
    if cli.no_idle_test {
        profile.idle_test = false;
        overridden.push("idle_test");
    }
    if let Some(text) = &cli.min_quality {
        let (start, hold) = parse_min_quality(text, profile.min_quality_hold)
            .unwrap_or_else(|message| settings_error(format!("--min-quality {text}: {message}")));
        profile.min_quality = start;
        profile.min_quality_hold = hold;
        overridden.push("min_quality");
        overridden.push("min_quality_hold");
        if let Err(message) = config::check_quality_gate(&profile) {
            settings_error(message);
        }
    }
    if cli.quiet {
        profile.quiet = true;
        overridden.push("quiet");
    }
    if cli.no_quiet {
        profile.quiet = false;
        overridden.push("quiet");
    }
    if let Err(error) = profile.validate() {
        settings_error(error);
    }
    // --check-config reports this one itself, from the profile.
    let unlisted_frequency = if cli.check_config { None } else { profile.frequency_warning() };
    if let Some(text) = unlisted_frequency {
        warn(text, &mut warnings);
    }
    Resolved { profile, warnings, set_keys, overridden }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Some(topic) = &cli.guide {
        return show_guide(topic);
    }
    if let Some(path) = &cli.write_example_config {
        return write_example_config(path);
    }
    if cli.list_devices {
        return list_devices();
    }
    let resolved = resolve(&cli);
    if cli.check_config {
        return check_config(&cli, &resolved);
    }
    let profile = resolved.profile;
    if cli.level && profile.quiet {
        settings_error("--level draws the meter on the console, so it cannot be used with quiet");
    }
    let quiet = profile.quiet;
    let say = |message: &str| {
        if !quiet {
            println!("{message}");
        }
    };

    // Ctrl+C asks the run to stop; the run ends the line, closes the logs
    // and returns. A second Ctrl+C, if the first did not work, ends the
    // program at once.
    let stop = Arc::new(AtomicBool::new(false));
    let handler_flag = Arc::clone(&stop);
    let handler = ctrlc::set_handler(move || {
        if handler_flag.swap(true, Ordering::SeqCst) {
            std::process::exit(130);
        }
    });
    if let Err(error) = handler {
        eprintln!("warning: Ctrl+C will not stop the program cleanly: {error}");
    }

    say(&format!("NavWhisper {}", env!("CARGO_PKG_VERSION")));
    if let Some(label) = profile.frequency_label() {
        say(&format!("Frequency: {label}"));
    }
    if profile.bandpass {
        say(&format!("Band-pass filter: {}", profile.bandpass_range()));
    }
    if !profile.strict_cr_lf {
        say("Strict CR/LF: off (every CR or LF ends a line)");
    }

    let rate = FrontEndConfig::default().sample_rate;
    let mut source: Box<dyn AudioSource> = match profile.mode {
        Mode::File => {
            let wav_file = profile.wav_file.as_deref().unwrap_or_default();
            match WavSource::open(wav_file) {
                Ok(source) => {
                    say(&format!("Decoding file: {wav_file}"));
                    if source.is_resampled() {
                        say(&format!("Resampling from {} Hz to {rate} Hz", source.input_rate()));
                    }
                    Box::new(source)
                }
                Err(error) => {
                    eprintln!("error: {error}");
                    return ExitCode::from(1);
                }
            }
        }
        Mode::Live => {
            // Decoded text may be part-way along a line, so unless quiet, start a fresh one.
            let gap = if quiet { "" } else { "\n" };
            let warn = Box::new(move |line: &str| eprintln!("{gap}{line}"));
            // The settings were checked, so the rate is a whole number in range.
            let device_rate = profile.sample_rate as u32;
            match LiveSource::open(profile.device.as_ref(), device_rate, Arc::clone(&stop), warn) {
                Ok(source) => {
                    say(&format!("Listening on {}... (Ctrl+C to stop)", source.description()));
                    if device_rate != rate {
                        say(&format!("Resampling from {device_rate} Hz to {rate} Hz"));
                    }
                    Box::new(source)
                }
                Err(error) => {
                    eprintln!("error: {error}");
                    return ExitCode::from(1);
                }
            }
        }
    };

    let config = FrontEndConfig {
        mark_freq: profile.mark_freq(),
        space_freq: profile.space_freq(),
        ..FrontEndConfig::default()
    };
    let window = profile.signal_quality_window as usize;
    let new_pipeline = |sinks: Vec<Box<dyn LineSink>>| {
        let pipeline =
            Pipeline::new(&config, profile.loop_gain, SoftLockParams { idle_test: profile.idle_test, ..SoftLockParams::default() }, window, LineAssembler::new(sinks).with_strict_cr_lf(profile.strict_cr_lf))
                .with_quality_gate(profile.min_quality as u8, profile.min_quality_hold as u8);
        if profile.bandpass {
            // The settings were checked, so the centre frequency is in range.
            pipeline.with_bandpass(profile.centre_freq).unwrap_or_else(|error| settings_error(error))
        } else {
            pipeline
        }
    };

    let result = if cli.level {
        // No sinks: the decoder runs only to measure the signal quality.
        println!("Input level meter: nothing is logged.");
        run_level(source.as_mut(), &mut new_pipeline(Vec::new()), &stop, &mut std::io::stdout())
    } else {
        let mut sinks: Vec<Box<dyn LineSink>> = Vec::new();
        if !quiet {
            sinks.push(Box::new(ConsoleSink::stdout()));
        }
        if let Err(error) = open_logs(&profile, &source.description(), source.input_rate(), &mut sinks, &say) {
            // Close what was opened, so no log is left half-written.
            for sink in &mut sinks {
                if let Err(e) = sink.close() {
                    eprintln!("warning: {e}");
                }
            }
            eprintln!("error: could not open log output: {error}");
            return ExitCode::from(1);
        }
        run(source.as_mut(), &mut new_pipeline(sinks), &stop)
    };
    // Close the sound card before saying anything more.
    drop(source);

    if let Err(error) = result {
        // The decoded text may stop part-way along a line, so start a new one.
        let gap = if quiet { "" } else { "\n" };
        eprintln!("{gap}error: {error}");
        return ExitCode::from(1);
    }
    if stop.load(Ordering::SeqCst) {
        if quiet {
            // Nothing else is on the console, so a short line on stderr is enough.
            eprintln!("Stopped by user.");
        } else {
            say("\n\nStopped by user.");
        }
    }
    ExitCode::SUCCESS
}

/// `--write-example-config [FILE]`: writes the example settings file.
fn write_example_config(path: &str) -> ExitCode {
    if let Err(error) = example::write(path) {
        eprintln!("error: {error}");
        return ExitCode::from(1);
    }
    let config = if path == example::DEFAULT_NAME {
        String::new()
    } else if path.contains(char::is_whitespace) {
        format!(" --config \"{path}\"")
    } else {
        format!(" --config {path}")
    };
    println!("Wrote the example settings to {path}.");
    println!("Edit it to suit you (navwhisper --guide settings explains every line), then try:");
    println!("  navwhisper --list-devices");
    println!("  navwhisper live{config} --check-config");
    println!("  navwhisper live{config} --level");
    ExitCode::SUCCESS
}

/// `--check-config`: shows the settings in use and checks what they need.
fn check_config(cli: &Cli, resolved: &Resolved) -> ExitCode {
    let profile = &resolved.profile;
    let devices = (profile.mode == Mode::Live).then(|| audio::list_devices(profile.sample_rate as u32));
    let source = cli.profile.as_deref().map(|name| (name, cli.config.as_str()));
    let report = check::report(&check::Inputs {
        profile,
        source,
        set_keys: &resolved.set_keys,
        overridden: &resolved.overridden,
        warnings: &resolved.warnings,
        devices,
    });
    print!("{}", report.text);
    if report.problems > 0 { ExitCode::from(1) } else { ExitCode::SUCCESS }
}

/// `--guide [TOPIC]`: prints the topic list, or one topic.
fn show_guide(topic: &str) -> ExitCode {
    let text = if topic.is_empty() { Ok(guide::list()) } else { guide::text(topic) };
    match text {
        Ok(text) => {
            print!("{text}");
            if !text.ends_with('\n') {
                println!();
            }
            ExitCode::SUCCESS
        }
        Err(error) => settings_error(error),
    }
}

/// `--list-devices`: prints the input devices, numbered as `device = N` counts them.
fn list_devices() -> ExitCode {
    let rate = FrontEndConfig::default().sample_rate;
    match audio::list_devices(rate) {
        Ok(devices) if devices.is_empty() => {
            eprintln!("error: no audio input devices found ({}) {}", audio::host_name(), audio::AUDIO_HINT);
            ExitCode::from(1)
        }
        Ok(devices) => {
            println!("Audio input devices ({}):", audio::host_name());
            for (index, device) in devices.iter().enumerate() {
                let mut notes = Vec::new();
                if device.is_default {
                    notes.push("default".to_string());
                }
                let notes = if notes.is_empty() { String::new() } else { format!("  [{}]", notes.join(", ")) };
                println!("  {index}: {}{notes}", device.name);
                if device.rates.is_empty() {
                    println!("      none of the usual sample rates found");
                } else {
                    println!("      can record at: {}", audio::rates_text(&device.rates));
                }
            }
            println!("Use the number, or part of the name, as device = ... in a profile, and set sample_rate to one of its rates.");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(1)
        }
    }
}

/// Opens the text log and the database that the profile asks for.
fn open_logs(
    profile: &Profile,
    source: &str,
    input_rate: u32,
    sinks: &mut Vec<Box<dyn LineSink>>,
    say: &dyn Fn(&str),
) -> Result<(), String> {
    if let Some(dir) = profile.log_dir.as_deref().filter(|s| !s.is_empty()) {
        let frequency = profile.frequency_label();
        let band = profile.bandpass.then(|| profile.bandpass_band());
        let converted_from = (input_rate != 48_000).then_some(input_rate);
        let log = TextLogSink::create(Path::new(dir), source, frequency.as_deref(), band.as_deref(), profile.strict_cr_lf, converted_from)
            .map_err(|e| format!("{dir}: {e}"))?;
        say(&format!("Logging decoded text to: {}", log.path().display()));
        sinks.push(Box::new(log));
    }
    if let Some(file) = profile.db_file.as_deref().filter(|s| !s.is_empty()) {
        let db = SqliteLogSink::create(Path::new(file))?;
        say(&format!("Logging decoded lines to database: {}", db.path().display()));
        // Note the run in the database; a mistake here must not stop the logging.
        let run = RunInfo {
            started: SystemTime::now(),
            frequency_khz: profile.frequency_khz,
            centre_freq_hz: profile.centre_freq,
            tones_inverted: profile.tones_inverted,
            bandpass: profile.bandpass,
            input_rate_hz: input_rate,
            strict_cr_lf: profile.strict_cr_lf,
        };
        match runinfo::record_run(db.path(), &run, &|f| format!("{} kHz", config::fmt_g(f))) {
            Ok(warnings) => {
                for warning in warnings {
                    eprintln!("warning: {warning}");
                }
            }
            Err(error) => eprintln!("warning: could not record this run in the database: {error}"),
        }
        sinks.push(Box::new(db));
    }
    Ok(())
}
