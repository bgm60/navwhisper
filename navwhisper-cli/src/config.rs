//! Settings files: named profiles in a TOML file.
//!
//! The file format is the one the Python program uses (`navtex.toml`), so
//! one file can serve both programs while they live side by side. A profile
//! is one `[section]`; keys left out take the defaults in [`Profile::default`].
//!
//! What is different from Python:
//!
//! * Settings that only matter to the old Python locks (character sync, FEC
//!   parity lock, ...) are still *accepted*, so existing files keep working,
//!   but they are ignored and each one produces a warning.
//! * `signal_strength_window` has been renamed `signal_quality_window`. The old
//!   name still works, with a warning.
//! * Three settings are refused if they ask for something this program does
//!   not implement: `weak_signal_lock = false`, a `window_type` other than
//!   "hamming", and an `oversample` other than 8.
//! * `sample_rate` is the rate the sound input is opened at, 8000 to 384000 Hz.
//!   The decoder itself always works at 48000 Hz, so audio at another rate is
//!   converted (see `resample`). It does not apply to recordings, which have
//!   their own rate in their header.
//!
//! Error messages for everything the two programs share are word-for-word
//! the Python messages; `tests/` compares them against `config_cases.txt`,
//! which `tools/dump_config.py` captured from the Python loader.

use std::fmt::Write as _;
use std::path::Path;

use toml::Value;

/// The mark and space tones are always this far apart (ITU-R M.476).
pub const TONE_SHIFT: f64 = 170.0;

/// The sample rate the decoder works at, and the default `sample_rate`.
pub const SUPPORTED_RATE: i64 = 48000;

/// The NAVTEX radio frequencies the program knows, in kHz. The frequency is
/// only a label (the decoder works on the audio tones), so any other
/// positive value is accepted too, with a warning.
pub const KNOWN_FREQUENCIES_KHZ: [f64; 5] = [424.0, 486.0, 490.0, 518.0, 4209.5];

/// Where the audio comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    File,
    Live,
}

/// A live audio device: its number in the device list, or part of its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Device {
    Index(i64),
    Name(String),
}

/// One validated profile.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub mode: Mode,
    pub wav_file: Option<String>,
    pub device: Option<Device>,
    pub log_dir: Option<String>,
    pub db_file: Option<String>,
    pub quiet: bool,
    pub sample_rate: i64,
    pub centre_freq: f64,
    pub tones_inverted: bool,
    /// Filter the audio to a 400 Hz band around `centre_freq` before decoding.
    pub bandpass: bool,
    /// A run of CR and LF characters is a line ending only if it holds both.
    pub strict_cr_lf: bool,
    /// Print nothing for a pair of characters that looks more like idle than
    /// like any repeated character.
    pub idle_test: bool,
    /// Print nothing until the signal quality reaches this reading (0 to 99).
    /// 0 turns the gate off.
    pub min_quality: i64,
    /// Once printing, stop when the signal quality falls below this reading.
    pub min_quality_hold: i64,
    pub loop_gain: f64,
    pub signal_quality_window: i64,
    /// The radio frequency in kHz that the logs are labelled with. It does
    /// not affect decoding.
    pub frequency_khz: Option<f64>,
}

impl Default for Profile {
    fn default() -> Self {
        Profile {
            mode: Mode::Live,
            wav_file: None,
            device: None,
            log_dir: None,
            db_file: None,
            quiet: false,
            sample_rate: SUPPORTED_RATE,
            centre_freq: 1700.0,
            tones_inverted: false,
            bandpass: false,
            strict_cr_lf: true,
            idle_test: true,
            min_quality: 12,
            min_quality_hold: 8,
            loop_gain: 0.05,
            signal_quality_window: 100,
            frequency_khz: None,
        }
    }
}

impl Profile {
    /// The frequency label as it is shown and logged, such as `518 kHz`.
    pub fn frequency_label(&self) -> Option<String> {
        self.frequency_khz.map(|f| format!("{} kHz", fmt_g(f)))
    }

    /// A warning if the frequency is not one of the known NAVTEX ones. It is
    /// still used as given: occasional and unofficial frequencies are fine.
    pub fn frequency_warning(&self) -> Option<String> {
        let f = self.frequency_khz?;
        if KNOWN_FREQUENCIES_KHZ.iter().any(|&known| (known - f).abs() < 1e-9) {
            return None;
        }
        let known: Vec<String> = KNOWN_FREQUENCIES_KHZ.iter().map(|&k| fmt_g(k)).collect();
        Some(format!(
            "frequency = {} kHz is not one of the known NAVTEX frequencies ({} kHz); \
             it is used as given, only as a label",
            fmt_g(f),
            known.join(", ")
        ))
    }

    /// The band-pass filter's pass band as it is written for the user, such
    /// as `1500 to 1900 Hz (400 Hz wide, around centre_freq)`.
    pub fn bandpass_range(&self) -> String {
        format!(
            "{} ({} Hz wide, around centre_freq)",
            self.bandpass_band(),
            fmt_g(crate::bandpass::BANDWIDTH_HZ)
        )
    }

    /// Just the band the filter passes, such as `1500 to 1900 Hz`.
    pub fn bandpass_band(&self) -> String {
        let half = crate::bandpass::BANDWIDTH_HZ / 2.0;
        format!("{} to {} Hz", fmt_g(self.centre_freq - half), fmt_g(self.centre_freq + half))
    }

    /// Audio frequency of the mark (binary 1) tone, in Hz.
    pub fn mark_freq(&self) -> f64 {
        let offset = TONE_SHIFT / 2.0;
        if self.tones_inverted { self.centre_freq - offset } else { self.centre_freq + offset }
    }

    /// Audio frequency of the space (binary 0) tone, in Hz.
    pub fn space_freq(&self) -> f64 {
        let offset = TONE_SHIFT / 2.0;
        if self.tones_inverted { self.centre_freq + offset } else { self.centre_freq - offset }
    }

    /// Checks that the settings make sense together. The command line calls
    /// this again after it changes a setting.
    pub fn validate(&self) -> Result<(), String> {
        if self.mode == Mode::File && self.wav_file.as_deref().is_none_or(str::is_empty) {
            return Err("mode = \"file\" requires wav_file to be set".to_string());
        }
        let has_log = self.log_dir.as_deref().is_some_and(|s| !s.is_empty())
            || self.db_file.as_deref().is_some_and(|s| !s.is_empty());
        if self.quiet && !has_log {
            return Err("quiet = true needs log_dir or db_file to be set, \
                        otherwise the decoder would produce no output at all"
                .to_string());
        }
        let (lowest, highest) = (crate::resample::MIN_RATE, crate::resample::MAX_RATE);
        let Some(rate) = u32::try_from(self.sample_rate).ok().filter(|rate| (lowest..=highest).contains(rate)) else {
            return Err(format!(
                "sample_rate = {} is not supported: rates from {lowest} to {highest} Hz are accepted",
                self.sample_rate
            ));
        };
        crate::resample::check_rate(rate).map_err(|reason| format!("sample_rate = {rate}: {reason}"))?;
        if let Some(f) = self.frequency_khz.filter(|f| !f.is_finite() || *f <= 0.0) {
            return Err(format!(
                "frequency must be a positive number of kHz (for example 518), got {}",
                py_float_repr(f)
            ));
        }
        let low = self.centre_freq - TONE_SHIFT / 2.0;
        let high = self.centre_freq + TONE_SHIFT / 2.0;
        let nyquist = SUPPORTED_RATE as f64 / 2.0;
        if low <= 0.0 || high >= nyquist {
            return Err(format!(
                "centre_freq ({} Hz) puts the tones at {} and {} Hz; both must be between \
                 0 Hz and half the sample rate ({} Hz).",
                fmt_g(self.centre_freq),
                fmt_g(low),
                fmt_g(high),
                fmt_g(nyquist)
            ));
        }
        if self.bandpass {
            crate::bandpass::check_centre(self.centre_freq).map_err(|reason| format!("bandpass = true: {reason}"))?;
        }
        // A sound input below 48 kHz is converted up, and the conversion keeps the
        // audio unchanged only up to 0.4 times the input's rate.
        let limit = crate::resample::flat_limit_hz(rate);
        if self.mode == Mode::Live && f64::from(rate) < SUPPORTED_RATE as f64 {
            if high >= limit {
                return Err(format!(
                    "centre_freq ({} Hz) puts the top tone at {} Hz, but with sample_rate = {rate} the audio is \
                     kept unchanged only up to {} Hz (0.4 times the sample rate). Lower centre_freq or use a \
                     higher sample_rate.",
                    fmt_g(self.centre_freq),
                    fmt_g(high),
                    fmt_g(limit)
                ));
            }
            let edge = self.centre_freq + crate::bandpass::BANDWIDTH_HZ / 2.0;
            if self.bandpass && edge >= limit {
                return Err(format!(
                    "bandpass = true with centre_freq ({} Hz) passes audio up to {} Hz, but with sample_rate = {rate} \
                     the audio is kept unchanged only up to {} Hz (0.4 times the sample rate). Lower centre_freq, \
                     use a higher sample_rate or turn bandpass off.",
                    fmt_g(self.centre_freq),
                    fmt_g(edge),
                    fmt_g(limit)
                ));
            }
        }
        Ok(())
    }
}

/// A profile that has been read, plus anything the user should be told.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    pub profile: Profile,
    pub warnings: Vec<String>,
    /// The settings the file itself gave a value to (the old name
    /// `signal_strength_window` counts as `signal_quality_window`), in file
    /// order. Every other setting has its default.
    pub set_keys: Vec<String>,
}

/// What type a setting must have.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Int,
    Float,
    Str,
    Bool,
    IntOrStr,
}

impl Kind {
    fn expected(self) -> &'static str {
        match self {
            Kind::Int => "int",
            Kind::Float => "float",
            Kind::Str => "str",
            Kind::Bool => "bool",
            Kind::IntOrStr => "int or str",
        }
    }
}

/// Settings that are used.
const USED: &[(&str, Kind)] = &[
    ("mode", Kind::Str),
    ("wav_file", Kind::Str),
    ("device", Kind::IntOrStr),
    ("log_dir", Kind::Str),
    ("db_file", Kind::Str),
    ("quiet", Kind::Bool),
    ("sample_rate", Kind::Int),
    ("centre_freq", Kind::Float),
    ("tones_inverted", Kind::Bool),
    ("bandpass", Kind::Bool),
    ("strict_cr_lf", Kind::Bool),
    ("idle_test", Kind::Bool),
    ("min_quality", Kind::Int),
    ("min_quality_hold", Kind::Int),
    ("loop_gain", Kind::Float),
    ("signal_quality_window", Kind::Int),
    ("frequency", Kind::Float),
];

/// How one setting is described in the built-in guide (`--guide settings`).
/// A test checks that every key in [`USED`] has exactly one entry here, so
/// the guide cannot miss a setting.
pub struct SettingDoc {
    pub key: &'static str,
    /// The type as a person would say it.
    pub kind: &'static str,
    /// The default, worked out from [`Profile::default`] where it is a value.
    pub default: fn(&Profile) -> String,
    pub meaning: &'static str,
}

/// The settings in the order the guide lists them.
pub const SETTING_DOCS: &[SettingDoc] = &[
    SettingDoc {
        key: "mode",
        kind: "\"live\" or \"file\"",
        default: |p| format!("\"{}\"", if p.mode == Mode::Live { "live" } else { "file" }),
        meaning: "Where the audio comes from: \"live\" is a sound input, \"file\" is a WAV recording.",
    },
    SettingDoc {
        key: "wav_file",
        kind: "text",
        default: |_| "none".to_string(),
        meaning: "The recording to decode. Required when mode = \"file\". A recording at another \
                  sample rate is converted to 48000 Hz automatically.",
    },
    SettingDoc {
        key: "device",
        kind: "number or text",
        default: |_| "none".to_string(),
        meaning: "Live input: its number in --list-devices, or part of its name (capital letters do not \
                  matter). If part of a name matches several devices, give more of it. If it is left \
                  out, the system's default input is used.",
    },
    SettingDoc {
        key: "log_dir",
        kind: "text",
        default: |_| "none".to_string(),
        meaning: "Folder for the text log, made if it is missing. Each run writes one file, named \
                  navtex_YYYYMMDD_HHMMSSZ.txt after the UTC start time.",
    },
    SettingDoc {
        key: "db_file",
        kind: "text",
        default: |_| "none".to_string(),
        meaning: "SQLite database that every decoded line is stored in. An existing database is added to. \
                  Use a local disk, not a network drive, and keep one database per frequency.",
    },
    SettingDoc {
        key: "quiet",
        kind: "true or false",
        default: |p| p.quiet.to_string(),
        meaning: "Print nothing on the console. It needs log_dir or db_file, otherwise there would be no \
                  output at all. Errors and warnings are still shown.",
    },
    SettingDoc {
        key: "frequency",
        kind: "number",
        default: |_| "none".to_string(),
        meaning: "The radio frequency in kHz, for example 518. It is only a label for the logs; nothing is \
                  tuned. 424, 486, 490, 518 and 4209.5 are the known NAVTEX frequencies, and any other \
                  positive number is accepted with a warning.",
    },
    SettingDoc {
        key: "centre_freq",
        kind: "number",
        default: |p| py_float_repr(p.centre_freq),
        meaning: "Hz, the midpoint of the two tones. They are always 170 Hz apart, so the mark tone is centre + 85 \
                  and the space tone is centre - 85.",
    },
    SettingDoc {
        key: "tones_inverted",
        kind: "true or false",
        default: |p| p.tones_inverted.to_string(),
        meaning: "Set to true if the mark tone is the lower one, for a receiver whose audio is the other way \
                  up.",
    },
    SettingDoc {
        key: "bandpass",
        kind: "true or false",
        default: |p| p.bandpass.to_string(),
        meaning: "Filter the audio to a band 400 Hz wide, centred on centre_freq, before it is decoded. Use it \
                  when the receiver passes a wide band of audio; if the receiver already has a narrow filter \
                  (a 400 Hz CW filter, say) it adds nothing. It needs centre_freq between 300 and 23000 Hz.",
    },
    SettingDoc {
        key: "strict_cr_lf",
        kind: "true or false",
        default: |p| p.strict_cr_lf.to_string(),
        meaning: "Treat a carriage return (CR) or line feed (LF) as the end of a line only when the other one \
                  comes straight after it, in either order. A CR or LF on its own is almost always a damaged \
                  character in a weak signal, so with this on it is shown as a space and the line carries on. \
                  This stops weak decodes breaking into many short lines. A lone CR or LF is held back until the \
                  next character, a fraction of a second.",
    },
    SettingDoc {
        key: "idle_test",
        kind: "true or false",
        default: |p| p.idle_test.to_string(),
        meaning: "Print nothing for a pair of received characters that the soft values explain better as an idle \
                  (phasing) signal than as any real character. Stations send idle signals between and inside \
                  messages, and on a weak signal noise turns them into stray W, A and ~ characters; this removes \
                  most of them. Set it to false for the older rule, which prints something for a damaged idle pair.",
    },
    SettingDoc {
        key: "min_quality",
        kind: "number",
        default: |p| p.min_quality.to_string(),
        meaning: "Print nothing until the signal quality reading (0 to 99) reaches this number. Below about 10 \
                  almost nothing decodes into readable text, only stray characters, so this keeps the junk out of \
                  the console and the logs. 0 prints everything.",
    },
    SettingDoc {
        key: "min_quality_hold",
        kind: "number",
        default: |p| p.min_quality_hold.to_string(),
        meaning: "Once text is being printed, carry on until the signal quality falls below this number (0 to \
                  min_quality). Keeping it below min_quality stops a reading that wobbles around one value from \
                  chopping the text into pieces.",
    },
    SettingDoc {
        key: "loop_gain",
        kind: "number",
        default: |p| py_float_repr(p.loop_gain),
        meaning: "Gain of the bit-clock loop. Leave it alone unless you know you need to change it.",
    },
    SettingDoc {
        key: "signal_quality_window",
        kind: "number",
        default: |p| p.signal_quality_window.to_string(),
        meaning: "How many bit decisions are averaged for the 00-99 signal quality reading.",
    },
    SettingDoc {
        key: "sample_rate",
        kind: "number",
        default: |p| p.sample_rate.to_string(),
        meaning: "The rate the sound input is opened at, 8000 to 384000 Hz; the audio is converted to 48000 Hz. Not used for recordings, which have their own rate.",
    },
];

/// The old name of `signal_quality_window`.
const OLD_WINDOW_KEY: &str = "signal_strength_window";

const LOCK_REASON: &str = "the character-sync and FEC-lock settings are not used by the weak-signal lock";

/// Settings that older files contain. They are type-checked like Python does,
/// then ignored with a warning.
const IGNORED: &[(&str, Kind, &str)] = &[
    ("weak_signal_lock", Kind::Bool, "navwhisper always uses the weak-signal lock"),
    ("engine", Kind::Str, "navwhisper always uses the Rust decoder"),
    ("window_type", Kind::Str, "navwhisper always uses the Hamming window"),
    ("oversample", Kind::Int, "navwhisper always uses 8x oversampling"),
    ("sync_window", Kind::Int, LOCK_REASON),
    ("char_acquire_threshold", Kind::Float, LOCK_REASON),
    ("char_drop_threshold", Kind::Float, LOCK_REASON),
    ("char_switch_margin", Kind::Float, LOCK_REASON),
    ("min_groups_for_acquire", Kind::Int, LOCK_REASON),
    ("fec_acquire_threshold", Kind::Float, LOCK_REASON),
    ("fec_switch_margin", Kind::Float, LOCK_REASON),
    ("min_samples_for_rate", Kind::Int, LOCK_REASON),
    ("rate_window", Kind::Int, LOCK_REASON),
    ("lock_window", Kind::Int, LOCK_REASON),
    ("phasing_burst_threshold", Kind::Int, LOCK_REASON),
];

const TONES_REPLACED: &str = "which is no longer used: the tones are now set with centre_freq \
    (the midpoint between mark and space, which are always 170 Hz apart) \
    and tones_inverted (true if mark is the lower tone). \
    Please edit the profile to use those instead.";

/// A value that passed its type check.
enum Checked {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
}

/// Reads one named profile from a TOML file and validates it.
pub fn load_profile(config_path: &str, profile_name: &str) -> Result<Loaded, String> {
    let path = Path::new(config_path);
    if !path.is_file() {
        return Err(not_found_message(config_path));
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("could not read {config_path}: {e}"))?;
    parse_profile(&text, config_path, profile_name)
}

/// The part of [`load_profile`] that works on text, so tests need no files.
pub fn parse_profile(text: &str, config_path: &str, profile_name: &str) -> Result<Loaded, String> {
    let data: toml::Table = text
        .parse()
        .map_err(|e: toml::de::Error| parse_error_message(config_path, &e.to_string()))?;

    let Some(section) = data.get(profile_name) else {
        let mut names: Vec<&str> = data.keys().map(String::as_str).collect();
        names.sort_unstable();
        let available = if names.is_empty() { "(none defined)".to_string() } else { names.join(", ") };
        return Err(format!(
            "no profile named {} in {config_path}. Available profiles: {available}",
            py_str_repr(profile_name)
        ));
    };
    let Value::Table(section) = section else {
        return Err(format!("[{profile_name}] must be a table of key = value pairs"));
    };

    let mut profile = Profile::default();
    let mut warnings = Vec::new();
    let mut set_keys: Vec<String> = Vec::new();
    // The ignored settings whose values are refused when they ask for
    // something this program cannot do. Checked after the shared validation,
    // so that the shared mistakes are reported first.
    let mut weak_signal_lock = true;
    let mut window_type = "hamming".to_string();
    let mut oversample = 8;
    let mut new_window_key = false;
    let mut old_window_key = false;

    // The table keeps the order of the file (the `preserve_order` feature),
    // so the first mistake in the file is the one reported, as in Python.
    for (key, raw) in section {
        if key == "mark_freq" || key == "space_freq" {
            return Err(format!("[{profile_name}] uses {}, {TONES_REPLACED}", py_str_repr(key)));
        }
        let known = USED.iter().find(|(k, _)| k == key).map(|&(_, kind)| kind);
        let ignored = IGNORED.iter().find(|(k, _, _)| k == key);
        let kind = if key == OLD_WINDOW_KEY {
            Kind::Int
        } else if let Some(kind) = known {
            kind
        } else if let Some(&(_, kind, _)) = ignored {
            kind
        } else {
            return Err(unrecognized_key_message(profile_name, key));
        };
        let value = check_type(key, kind, raw)?;
        set_keys.push(if key == OLD_WINDOW_KEY { "signal_quality_window".to_string() } else { key.clone() });

        match (key.as_str(), value) {
            ("mode", Checked::Str(s)) => {
                profile.mode = match s.as_str() {
                    "file" => Mode::File,
                    "live" => Mode::Live,
                    _ => return Err(format!("mode must be \"file\" or \"live\", got {}", py_str_repr(&s))),
                }
            }
            ("wav_file", Checked::Str(s)) => profile.wav_file = Some(s),
            ("device", Checked::Int(i)) => profile.device = Some(Device::Index(i)),
            ("device", Checked::Str(s)) => profile.device = Some(Device::Name(s)),
            ("log_dir", Checked::Str(s)) => profile.log_dir = Some(s),
            ("db_file", Checked::Str(s)) => profile.db_file = Some(s),
            ("quiet", Checked::Bool(b)) => profile.quiet = b,
            ("sample_rate", Checked::Int(i)) => profile.sample_rate = i,
            ("centre_freq", Checked::Float(f)) => profile.centre_freq = f,
            ("tones_inverted", Checked::Bool(b)) => profile.tones_inverted = b,
            ("bandpass", Checked::Bool(b)) => profile.bandpass = b,
            ("strict_cr_lf", Checked::Bool(b)) => profile.strict_cr_lf = b,
            ("idle_test", Checked::Bool(b)) => profile.idle_test = b,
            ("min_quality", Checked::Int(i)) => profile.min_quality = i,
            ("min_quality_hold", Checked::Int(i)) => profile.min_quality_hold = i,
            ("loop_gain", Checked::Float(f)) => profile.loop_gain = f,
            ("frequency", Checked::Float(f)) => profile.frequency_khz = Some(f),
            ("signal_quality_window", Checked::Int(i)) => {
                new_window_key = true;
                profile.signal_quality_window = i;
            }
            (OLD_WINDOW_KEY, Checked::Int(i)) => {
                old_window_key = true;
                profile.signal_quality_window = i;
                warnings.push(format!(
                    "[{profile_name}] '{OLD_WINDOW_KEY}' is deprecated: \
                     use 'signal_quality_window' instead"
                ));
            }
            ("weak_signal_lock", Checked::Bool(b)) => weak_signal_lock = b,
            ("window_type", Checked::Str(s)) => window_type = s,
            ("oversample", Checked::Int(i)) => oversample = i,
            _ => {}
        }
        if let Some(&(_, _, reason)) = ignored {
            warnings.push(format!("[{profile_name}] '{key}' is ignored: {reason}"));
        }
    }

    // The same order as Python's checks, so the same mistake is reported first.
    profile.validate()?;
    // Python's own check of the engine name is not repeated here: any value of
    // the right type is ignored.
    if !weak_signal_lock {
        return Err("weak_signal_lock = false is not supported: navwhisper has only the \
                    weak-signal lock (remove the key or set it to true)"
            .to_string());
    }
    if window_type != "hamming" {
        return Err(format!(
            "window_type = {} is not supported: navwhisper implements only \"hamming\"",
            py_str_repr(&window_type)
        ));
    }
    if oversample != 8 {
        return Err(format!("oversample = {oversample} is not supported: navwhisper implements only 8"));
    }
    if new_window_key && old_window_key {
        return Err(format!(
            "[{profile_name}] sets both 'signal_quality_window' and '{OLD_WINDOW_KEY}': \
             use only 'signal_quality_window'"
        ));
    }
    if profile.signal_quality_window < 1 {
        let key = if old_window_key { OLD_WINDOW_KEY } else { "signal_quality_window" };
        return Err(format!("{key} must be at least 1, got {}", profile.signal_quality_window));
    }
    check_quality_gate(&profile)?;
    Ok(Loaded { profile, warnings, set_keys })
}

/// The quality gate's two numbers must be readings (0 to 99), and the hold
/// level cannot be above the start level.
pub fn check_quality_gate(profile: &Profile) -> Result<(), String> {
    for (key, value) in [("min_quality", profile.min_quality), ("min_quality_hold", profile.min_quality_hold)] {
        if !(0..=99).contains(&value) {
            return Err(format!("{key} must be between 0 and 99, got {value}"));
        }
    }
    if profile.min_quality_hold > profile.min_quality && profile.min_quality > 0 {
        return Err(format!(
            "min_quality_hold ({}) cannot be above min_quality ({})",
            profile.min_quality_hold, profile.min_quality
        ));
    }
    Ok(())
}

/// What to say when the settings file is not there: how to make one.
fn not_found_message(config_path: &str) -> String {
    let name = if config_path == crate::example::DEFAULT_NAME {
        String::new()
    } else if config_path.contains(char::is_whitespace) {
        format!(" \"{config_path}\"")
    } else {
        format!(" {config_path}")
    };
    format!(
        "config file not found: {config_path}. To make an example settings file, \
         run: navwhisper --write-example-config{name}"
    )
}

/// What to say about a settings file that is not valid TOML: the parser's
/// own message, then a hint for the two mistakes newcomers make most, then
/// where to read about the settings.
fn parse_error_message(config_path: &str, detail: &str) -> String {
    let mut message = format!("could not parse {config_path}: {}", detail.trim_end());
    if detail.contains("escape") {
        message.push_str(
            "\n\nHint: in a double-quoted text a backslash starts an escape, so write \
             Windows paths in single quotes, like this: log_dir = 'C:\\logs'",
        );
    } else if detail.contains("must be quoted") || detail.contains("invalid boolean") {
        message.push_str(
            "\n\nHint: text values go in quotes, for example mode = \"live\" or \
             device = \"USB Audio\" (numbers and true or false do not).",
        );
    }
    message.push_str("\nSee: navwhisper --guide settings");
    message
}

/// What to say about a setting that is not one of the known ones: the
/// likeliest intended setting when one is close, otherwise all the valid ones.
fn unrecognized_key_message(profile_name: &str, key: &str) -> String {
    let found = py_str_repr(key);
    match closest_key(key) {
        Some(near) => format!(
            "[{profile_name}] has unrecognized key {found}. Did you mean {}? \
             (navwhisper --guide settings describes the settings)",
            py_str_repr(near)
        ),
        None => format!(
            "[{profile_name}] has unrecognized key {found}. Valid keys: {}. \
             For the main settings, see: navwhisper --guide settings",
            valid_keys().join(", ")
        ),
    }
}

/// The setting nearest to `key` (ignoring capital letters), if one is near
/// enough to be a typing slip: one letter out for a short key, two for a
/// longer one. Only settings that do something are suggested: the accepted
/// but ignored ones, and the old name of `signal_quality_window`, are not.
fn closest_key(key: &str) -> Option<&'static str> {
    let typed = key.to_lowercase();
    let limit = if typed.chars().count() <= 4 { 1 } else { 2 };
    SETTING_DOCS
        .iter()
        .map(|doc| (edit_distance(&typed, doc.key), doc.key))
        .filter(|&(distance, _)| distance <= limit)
        .min()
        .map(|(_, key)| key)
}

/// The number of single-letter changes (insert, delete, replace) that turn
/// `a` into `b`.
pub(crate) fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut current = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let replace = previous[j] + usize::from(ca != *cb);
            current.push(replace.min(previous[j + 1] + 1).min(current[j] + 1));
        }
        previous = current;
    }
    previous[b.len()]
}

/// Every key a profile may contain, sorted, as Python lists them.
fn valid_keys() -> Vec<&'static str> {
    let mut keys: Vec<&str> = USED.iter().map(|&(k, _)| k).collect();
    keys.extend(IGNORED.iter().map(|&(k, _, _)| k));
    keys.push(OLD_WINDOW_KEY);
    keys.sort_unstable();
    keys
}

/// Python's rules for accepting a value: an int is accepted where a float is
/// wanted, but a bool is never accepted as a number.
fn check_type(key: &str, kind: Kind, raw: &Value) -> Result<Checked, String> {
    let accepted = match (kind, raw) {
        (Kind::Bool, Value::Boolean(b)) => Some(Checked::Bool(*b)),
        (Kind::Int | Kind::IntOrStr, Value::Integer(i)) => Some(Checked::Int(*i)),
        (Kind::Float, Value::Integer(i)) => Some(Checked::Float(*i as f64)),
        (Kind::Float, Value::Float(f)) => Some(Checked::Float(*f)),
        (Kind::Str | Kind::IntOrStr, Value::String(s)) => Some(Checked::Str(s.clone())),
        _ => None,
    };
    accepted.ok_or_else(|| {
        let hint = if key == "weak_signal_lock" {
            " (the levels were replaced by a switch: use true or false)"
        } else {
            ""
        };
        format!(
            "{key}: expected {}, got {} ({}){hint}",
            kind.expected(),
            py_type_name(raw),
            py_repr(raw)
        )
    })
}

// ---------------------------------------------------------------------------
// Python-style text, so that error messages match the Python program's
// ---------------------------------------------------------------------------

fn py_type_name(v: &Value) -> &'static str {
    match v {
        Value::String(_) => "str",
        Value::Integer(_) => "int",
        Value::Float(_) => "float",
        Value::Boolean(_) => "bool",
        Value::Datetime(d) => match (d.date.is_some(), d.time.is_some()) {
            (true, true) => "datetime",
            (true, false) => "date",
            _ => "time",
        },
        Value::Array(_) => "list",
        Value::Table(_) => "dict",
    }
}

/// `repr()` of a value, as Python writes it.
fn py_repr(v: &Value) -> String {
    match v {
        Value::String(s) => py_str_repr(s),
        Value::Integer(i) => i.to_string(),
        Value::Float(f) => py_float_repr(*f),
        Value::Boolean(true) => "True".to_string(),
        Value::Boolean(false) => "False".to_string(),
        Value::Datetime(d) => d.to_string(),
        Value::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Table(t) => format!(
            "{{{}}}",
            t.iter()
                .map(|(k, v)| format!("{}: {}", py_str_repr(k), py_repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// `repr()` of a string: single quotes unless the text has a single quote and
/// no double quote.
pub fn py_str_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::new();
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// `repr()` of a float: `1700.0`, `0.0125`, `1e-05`, `inf`, `nan`.
pub fn py_float_repr(f: f64) -> String {
    if f.is_nan() {
        return "nan".to_string();
    }
    if f.is_infinite() {
        return if f > 0.0 { "inf" } else { "-inf" }.to_string();
    }
    // Rust's shortest round-trip digits are the same digits Python prints;
    // only the exponent notation differs (`1e-5` against `1e-05`).
    let text = format!("{f:?}");
    match text.split_once('e') {
        Some((mantissa, exp)) => {
            let (sign, digits) = match exp.strip_prefix('-') {
                Some(d) => ('-', d),
                None => ('+', exp),
            };
            format!("{mantissa}e{sign}{digits:0>2}")
        }
        None => text,
    }
}

/// Python's `format(x, "g")`: six significant digits, trailing zeros removed.
pub fn fmt_g(x: f64) -> String {
    if x == 0.0 {
        return "0".to_string();
    }
    if !x.is_finite() {
        return py_float_repr(x);
    }
    // Rounding to six digits first can change the exponent (999999.5 -> 1e+06).
    let sci = format!("{x:.5e}");
    let (mantissa, exp) = sci.split_once('e').expect("exponent form always has an e");
    let exp: i32 = exp.parse().expect("exponent is a number");
    let trim = |s: &str| -> String {
        if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s.to_string() }
    };
    if !(-4..6).contains(&exp) {
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", trim(mantissa), exp.abs())
    } else {
        trim(&format!("{:.*}", (5 - exp) as usize, x))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn load(text: &str) -> Result<Loaded, String> {
        parse_profile(text, "cfg.toml", "p")
    }

    fn err(text: &str) -> String {
        load(text).expect_err("the profile should be refused")
    }

    // --- Python oracle ----------------------------------------------------

    /// One case from `config_cases.txt`.
    struct Case {
        name: String,
        profile: String,
        toml: String,
        result: String,
    }

    fn read_cases() -> Vec<Case> {
        let path = format!("{}/../test-vectors/config_cases.txt", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(path).expect("config_cases.txt is missing");
        let text = text.replace("\r\n", "\n");
        let mut cases = Vec::new();
        for block in text.split("### ").skip(1) {
            let (name, rest) = block.split_once('\n').unwrap();
            let rest = rest.strip_prefix("profile: ").unwrap();
            let (profile, rest) = rest.split_once('\n').unwrap();
            let rest = rest.strip_prefix("--- toml\n").unwrap();
            let (toml, result) = rest.split_once("\n--- result\n").unwrap();
            cases.push(Case {
                name: name.to_string(),
                profile: profile.to_string(),
                toml: toml.to_string(),
                result: result.trim_end().to_string(),
            });
        }
        cases
    }

    fn opt_str(v: &Option<String>) -> String {
        v.as_deref().map_or("None".to_string(), py_str_repr)
    }

    /// The profile in the same words `dump_config.py` uses.
    fn describe(p: &Profile) -> String {
        let device = match &p.device {
            None => "None".to_string(),
            Some(Device::Index(i)) => i.to_string(),
            Some(Device::Name(s)) => py_str_repr(s),
        };
        let b = |v: bool| if v { "True" } else { "False" };
        [
            "ok".to_string(),
            format!("mode={}", py_str_repr(if p.mode == Mode::File { "file" } else { "live" })),
            format!("wav_file={}", opt_str(&p.wav_file)),
            format!("device={device}"),
            format!("log_dir={}", opt_str(&p.log_dir)),
            format!("db_file={}", opt_str(&p.db_file)),
            format!("quiet={}", b(p.quiet)),
            format!("sample_rate={}", p.sample_rate),
            format!("centre_freq={}", py_float_repr(p.centre_freq)),
            format!("tones_inverted={}", b(p.tones_inverted)),
            format!("loop_gain={}", py_float_repr(p.loop_gain)),
            format!("signal_window={}", p.signal_quality_window),
        ]
        .join("\n")
    }

    #[test]
    fn every_case_agrees_with_the_python_loader() {
        let cases = read_cases();
        assert!(cases.len() >= 40, "only {} cases found", cases.len());
        let example = format!("{}/../test-vectors/navtex.example.toml", env!("CARGO_MANIFEST_DIR"));
        let mut checked = (0, 0);
        for case in &cases {
            let toml = if case.toml == "@example" {
                std::fs::read_to_string(&example).unwrap().replace("\r\n", "\n")
            } else {
                case.toml.clone()
            };
            let got = match parse_profile(&toml, "<FILE>", &case.profile) {
                Ok(loaded) => {
                    checked.0 += 1;
                    describe(&loaded.profile)
                }
                Err(e) => {
                    checked.1 += 1;
                    format!("error: {e}")
                }
            };
            assert_eq!(got, case.result, "case {}", case.name);
        }
        // Both kinds of outcome were really exercised.
        assert!(checked.0 >= 15 && checked.1 >= 20, "{checked:?}");
    }

    // --- The text helpers -------------------------------------------------

    #[test]
    fn python_style_g_format() {
        let cases = [
            (50.0, "50"), (-35.0, "-35"), (135.0, "135"), (24000.0, "24000"), (23915.0, "23915"),
            (1700.5, "1700.5"), (0.0, "0"), (0.0001, "0.0001"), (0.00001234, "1.234e-05"),
            (123456.0, "123456"), (1234567.0, "1.23457e+06"), (999999.5, "1e+06"),
            (0.1 + 0.2, "0.3"), (-85.0, "-85"),
        ];
        for (x, want) in cases {
            assert_eq!(fmt_g(x), want, "{x}");
        }
    }

    #[test]
    fn python_style_float_and_string_repr() {
        assert_eq!(py_float_repr(1700.0), "1700.0");
        assert_eq!(py_float_repr(0.0125), "0.0125");
        assert_eq!(py_float_repr(1e-5), "1e-05");
        assert_eq!(py_float_repr(1e22), "1e+22");
        assert_eq!(py_float_repr(f64::INFINITY), "inf");
        assert_eq!(py_str_repr("abc"), "'abc'");
        assert_eq!(py_str_repr("it's"), "\"it's\"");
        assert_eq!(py_str_repr("a'b\"c"), "'a\\'b\"c'");
        assert_eq!(py_str_repr("C:\\x\n"), "'C:\\\\x\\n'");
    }

    // --- Things the Python oracle does not cover --------------------------

    #[test]
    fn defaults_match_the_python_defaults() {
        let p = load("[p]\n").unwrap();
        assert_eq!(p.profile, Profile::default());
        assert!(p.warnings.is_empty());
        assert_eq!(p.profile.mark_freq(), 1785.0);
        assert_eq!(p.profile.space_freq(), 1615.0);
    }

    #[test]
    fn inverted_tones_swap_mark_and_space() {
        let p = load("[p]\ntones_inverted = true\ncentre_freq = 1500\n").unwrap().profile;
        assert_eq!((p.mark_freq(), p.space_freq()), (1415.0, 1585.0));
    }

    #[test]
    fn old_lock_settings_are_accepted_with_one_warning_each() {
        let text = "[p]\nweak_signal_lock = true\nengine = \"python\"\nwindow_type = \"hamming\"\n\
                    oversample = 8\nsync_window = 250\nchar_acquire_threshold = 0.6\n\
                    char_drop_threshold = 0.46\nchar_switch_margin = 0.2\nmin_groups_for_acquire = 25\n\
                    fec_acquire_threshold = 0.6\nfec_switch_margin = 0.2\nmin_samples_for_rate = 5\n\
                    rate_window = 30\nlock_window = 15\nphasing_burst_threshold = 4\n";
        let loaded = load(text).unwrap();
        assert_eq!(loaded.profile, Profile::default());
        assert_eq!(loaded.warnings.len(), 15);
        assert!(loaded.warnings[0].contains("[p] 'weak_signal_lock' is ignored"));
        assert!(loaded.warnings.iter().all(|w| w.starts_with("[p] '") && w.contains("is ignored")));
    }

    #[test]
    fn ignored_settings_are_still_type_checked() {
        assert_eq!(err("[p]\nsync_window = \"x\"\n"), "sync_window: expected int, got str ('x')");
        assert_eq!(
            err("[p]\nweak_signal_lock = \"normal\"\n"),
            "weak_signal_lock: expected bool, got str ('normal') \
             (the levels were replaced by a switch: use true or false)"
        );
        assert_eq!(err("[p]\nchar_drop_threshold = true\n"), "char_drop_threshold: expected float, got bool (True)");
    }

    #[test]
    fn the_four_unsupported_settings_are_refused() {
        assert!(err("[p]\nweak_signal_lock = false\n").starts_with("weak_signal_lock = false is not supported"));
        assert_eq!(
            err("[p]\nwindow_type = \"hann\"\n"),
            "window_type = 'hann' is not supported: navwhisper implements only \"hamming\""
        );
        assert_eq!(
            err("[p]\noversample = 4\n"),
            "oversample = 4 is not supported: navwhisper implements only 8"
        );
    }

    /// The error for a profile in live mode, or `None` if it is accepted.
    fn live_error(body: &str) -> Option<String> {
        let text = format!("[p]\nmode = \"live\"\n{body}");
        load(&text).err()
    }

    #[test]
    fn any_usual_sample_rate_is_accepted_and_the_others_are_refused_with_the_reason() {
        for rate in [8000, 11025, 22050, 44100, 48000, 96000, 192000, 384000] {
            assert_eq!(live_error(&format!("sample_rate = {rate}\n")), None, "{rate}");
        }
        for rate in [0, -48000, 7999, 384001, 5_000_000_000_i64] {
            assert_eq!(
                live_error(&format!("sample_rate = {rate}\n")),
                Some(format!("sample_rate = {rate} is not supported: rates from 8000 to 384000 Hz are accepted")),
                "{rate}"
            );
        }
        let odd = live_error("sample_rate = 44101\n").unwrap();
        assert!(odd.starts_with("sample_rate = 44101: ") && odd.contains("not a usual rate"), "{odd}");
    }

    #[test]
    fn a_bad_rate_is_refused_in_file_mode_too_but_a_low_one_does_not_limit_the_tones() {
        let file = |body: &str| load(&format!("[p]\nmode = \"file\"\nwav_file = \"a.wav\"\n{body}"));
        assert!(file("sample_rate = 100\n").is_err());
        // In file mode the rate is not used, so it cannot limit centre_freq.
        assert!(file("sample_rate = 8000\ncentre_freq = 3500\n").is_ok());
    }

    #[test]
    fn a_low_sound_rate_limits_the_tones_to_where_the_conversion_is_flat() {
        // At 8000 Hz the flat part ends at 3200 Hz.
        assert_eq!(live_error("sample_rate = 8000\ncentre_freq = 3000\n"), None);
        assert_eq!(
            live_error("sample_rate = 8000\ncentre_freq = 3200\n").unwrap(),
            "centre_freq (3200 Hz) puts the top tone at 3285 Hz, but with sample_rate = 8000 the audio is kept \
             unchanged only up to 3200 Hz (0.4 times the sample rate). Lower centre_freq or use a higher sample_rate."
        );
        // A top tone exactly at the limit is refused too.
        assert!(live_error("sample_rate = 8000\ncentre_freq = 3115\n").unwrap().contains("puts the top tone at 3200 Hz"));
        // 48000 and above are never limited this way, but the decoder's own limit stays.
        assert_eq!(live_error("sample_rate = 96000\ncentre_freq = 20000\n"), None);
        assert!(live_error("sample_rate = 96000\ncentre_freq = 30000\n").unwrap().contains("half the sample rate (24000 Hz)"));
        assert_eq!(live_error("sample_rate = 48000\ncentre_freq = 20000\n"), None);
    }

    #[test]
    fn the_filter_band_must_also_lie_in_the_flat_part() {
        assert_eq!(live_error("sample_rate = 8000\ncentre_freq = 2900\nbandpass = true\n"), None);
        assert_eq!(
            live_error("sample_rate = 8000\ncentre_freq = 3000\nbandpass = true\n").unwrap(),
            "bandpass = true with centre_freq (3000 Hz) passes audio up to 3200 Hz, but with sample_rate = 8000 the \
             audio is kept unchanged only up to 3200 Hz (0.4 times the sample rate). Lower centre_freq, use a \
             higher sample_rate or turn bandpass off."
        );
        // Without the filter the same centre is fine.
        assert_eq!(live_error("sample_rate = 8000\ncentre_freq = 3000\n"), None);
    }

    #[test]
    fn the_shared_mistakes_are_reported_before_the_unsupported_ones() {
        assert!(err("[p]\nmode = \"tape\"\nweak_signal_lock = false\n").starts_with("mode must be"));
    }

    #[test]
    fn signal_strength_window_is_renamed() {
        let new = load("[p]\nsignal_quality_window = 40\n").unwrap();
        assert_eq!(new.profile.signal_quality_window, 40);
        assert!(new.warnings.is_empty());

        let old = load("[p]\nsignal_strength_window = 60\n").unwrap();
        assert_eq!(old.profile.signal_quality_window, 60);
        assert_eq!(
            old.warnings,
            ["[p] 'signal_strength_window' is deprecated: use 'signal_quality_window' instead"]
        );

        assert_eq!(
            err("[p]\nsignal_quality_window = 40\nsignal_strength_window = 60\n"),
            "[p] sets both 'signal_quality_window' and 'signal_strength_window': use only 'signal_quality_window'"
        );
        assert_eq!(err("[p]\nsignal_quality_window = 0\n"), "signal_quality_window must be at least 1, got 0");
        assert_eq!(err("[p]\nsignal_strength_window = -3\n"), "signal_strength_window must be at least 1, got -3");
    }

    #[test]
    fn an_unknown_key_that_is_nowhere_near_lists_the_valid_ones() {
        let message = err("[p]\nbandwidth = 5\n");
        assert!(message.starts_with("[p] has unrecognized key 'bandwidth'. Valid keys: bandpass, centre_freq, char_acquire_threshold, "));
        assert!(message.contains("signal_quality_window"));
        assert!(message.contains("signal_strength_window"));
        assert!(message.ends_with("For the main settings, see: navwhisper --guide settings"), "{message}");
    }

    #[test]
    fn a_mistyped_key_gets_a_suggestion_instead_of_the_list() {
        for (typed, meant) in [
            ("devise", "device"),
            ("Device", "device"),
            ("qiuet", "quiet"),
            ("bandpas", "bandpass"),
            ("band_pass", "bandpass"),
            ("centre_freq_", "centre_freq"),
            ("frequncy", "frequency"),
            ("loop_gane", "loop_gain"),
            ("log_dirr", "log_dir"),
            ("db_fil", "db_file"),
            ("sample_rte", "sample_rate"),
            ("tones_inverte", "tones_inverted"),
            ("signal_quality_windw", "signal_quality_window"),
        ] {
            let message = err(&format!("[p]\n{typed} = 5\n"));
            assert_eq!(
                message,
                format!(
                    "[p] has unrecognized key '{typed}'. Did you mean '{meant}'? \
                     (navwhisper --guide settings describes the settings)"
                )
            );
        }
    }

    #[test]
    fn a_short_key_must_be_nearer_than_a_long_one_before_it_is_suggested() {
        // Two letters out of a 3-letter key is not a slip.
        assert_eq!(closest_key("dbx"), None);
        assert_eq!(closest_key("modes"), Some("mode"));
        assert_eq!(closest_key("zzzzzz"), None);
        assert_eq!(closest_key(""), None);
    }

    #[test]
    fn only_settings_that_do_something_are_suggested() {
        // Every setting the guide describes is its own nearest setting.
        for doc in SETTING_DOCS {
            assert_eq!(closest_key(doc.key), Some(doc.key));
        }
        // A slip near a key that is accepted but ignored is not sent there.
        for ignored in ["sync_windo", "oversampl", "engin", "lock_windo", "weak_signal_loc"] {
            let message = err(&format!("[p]\n{ignored} = 5\n"));
            assert!(message.contains("Valid keys: ") && !message.contains("Did you mean"), "{ignored}: {message}");
        }
        // And the old name of a setting is not suggested in place of the new one.
        assert_eq!(closest_key("signal_strength_windw"), None);
    }

    #[test]
    fn edit_distance_counts_single_letter_changes() {
        assert_eq!(edit_distance("", ""), 0);
        assert_eq!(edit_distance("abc", "abc"), 0);
        assert_eq!(edit_distance("abc", ""), 3);
        assert_eq!(edit_distance("", "abc"), 3);
        assert_eq!(edit_distance("devise", "device"), 1);
        assert_eq!(edit_distance("qiuet", "quiet"), 2);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
    }

    #[test]
    fn bad_toml_and_missing_files_are_reported() {
        let message = err("[p\nmode = ");
        assert!(message.starts_with("could not parse cfg.toml: "), "{message}");

        let dir = TempDir::new();
        let missing = dir.path().join("nothing.toml");
        let missing = missing.to_str().unwrap();
        assert_eq!(
            load_profile(missing, "p").unwrap_err(),
            format!("config file not found: {missing}. To make an example settings file, run: navwhisper --write-example-config {missing}")
        );

        let file = dir.path().join("c.toml");
        std::fs::write(&file, "[p]\nmode = \"file\"\nwav_file = \"a.wav\"\n").unwrap();
        let loaded = load_profile(file.to_str().unwrap(), "p").unwrap();
        assert_eq!(loaded.profile.wav_file.as_deref(), Some("a.wav"));
    }

    #[test]
    fn a_missing_settings_file_says_how_to_make_one() {
        assert_eq!(
            not_found_message("navtex.toml"),
            "config file not found: navtex.toml. To make an example settings file, run: navwhisper --write-example-config"
        );
        assert!(not_found_message("my.toml").ends_with("run: navwhisper --write-example-config my.toml"));
        assert!(not_found_message("my file.toml").ends_with("run: navwhisper --write-example-config \"my file.toml\""));
    }

    #[test]
    fn a_settings_file_that_is_not_valid_toml_gets_a_hint_for_the_common_slips() {
        let backslash = err("[p]\nlog_dir = \"C:\\logs\"\n".replace("\\\\", "\\").as_str());
        assert!(backslash.starts_with("could not parse cfg.toml: "), "{backslash}");
        assert!(backslash.contains("Hint: in a double-quoted text a backslash starts an escape"), "{backslash}");
        assert!(backslash.contains("log_dir = 'C:\\logs'"), "{backslash}");
        assert!(backslash.ends_with("See: navwhisper --guide settings"), "{backslash}");

        // Text that starts with t or f is taken for a boolean, so it gets a different parser message.
        for slip in ["mode = live", "mode = file", "device = USB Audio", "device = front mic"] {
            let unquoted = err(&format!("[p]\n{slip}\n"));
            assert!(unquoted.contains("Hint: text values go in quotes"), "{slip}: {unquoted}");
            assert!(!unquoted.contains("backslash"), "{slip}: {unquoted}");
        }
        // The examples the hints give are themselves valid.
        assert!(load("[p]\nmode = \"file\"\nwav_file = \"a.wav\"\nlog_dir = 'C:\\logs'\ndevice = \"USB Audio\"\n").is_ok());

        // Any other slip gets no hint, but still the pointer.
        let other = err("[p\nmode = ");
        assert!(!other.contains("Hint:"), "{other}");
        assert!(other.ends_with("See: navwhisper --guide settings"), "{other}");
    }

    #[test]
    fn validate_can_be_run_again_after_the_command_line_changes_things() {
        let mut p = Profile { mode: Mode::File, wav_file: Some("a.wav".into()), quiet: true, ..Profile::default() };
        assert!(p.validate().unwrap_err().starts_with("quiet = true needs log_dir or db_file"));
        p.db_file = Some("x.db".into());
        assert!(p.validate().is_ok());
        p.wav_file = Some(String::new());
        assert_eq!(p.validate().unwrap_err(), "mode = \"file\" requires wav_file to be set");
    }

    #[test]
    fn every_example_profile_loads_with_warnings_only() {
        let path = format!("{}/../test-vectors/navtex.example.toml", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(path).unwrap();
        let loaded = parse_profile(&text, "example", "conservative").unwrap();
        // char sync and FEC settings in the file are reported as ignored
        assert!(loaded.warnings.iter().any(|w| w.contains("'sync_window' is ignored")));
        assert_eq!(loaded.profile.loop_gain, 0.19);
    }

    #[test]
    fn the_rust_example_file_loads_cleanly() {
        let path = format!("{}/../navtex.example.toml", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(path).unwrap();
        let table: toml::Table = text.parse().unwrap();
        let names: Vec<&String> = table.keys().collect();
        assert_eq!(names, ["live", "live_inverted", "recording"]);
        for name in names {
            let loaded = parse_profile(&text, "navtex.example.toml", name).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(loaded.warnings.is_empty(), "{name}: {:?}", loaded.warnings);
        }
        let inverted = parse_profile(&text, "x", "live_inverted").unwrap().profile;
        assert!(inverted.tones_inverted && inverted.device == Some(Device::Name("USB Audio".into())));
        let recording = parse_profile(&text, "x", "recording").unwrap().profile;
        assert!(recording.quiet && recording.mode == Mode::File);
    }

    // --- The frequency label ----------------------------------------------

    #[test]
    fn the_frequency_is_a_label_that_defaults_to_none() {
        assert_eq!(load("[p]\n").unwrap().profile.frequency_khz, None);
        assert_eq!(load("[p]\n").unwrap().profile.frequency_label(), None);
        for (text, want) in [("518", 518.0), ("490.0", 490.0), ("4209.5", 4209.5), ("4228", 4228.0)] {
            let p = load(&format!("[p]\nfrequency = {text}\n")).unwrap().profile;
            assert_eq!(p.frequency_khz, Some(want), "{text}");
        }
        // The label never changes the tones.
        let p = load("[p]\nfrequency = 4209.5\n").unwrap().profile;
        assert_eq!((p.mark_freq(), p.space_freq()), (1785.0, 1615.0));
    }

    #[test]
    fn the_frequency_label_reads_naturally() {
        let label = |f: f64| Profile { frequency_khz: Some(f), ..Profile::default() }.frequency_label().unwrap();
        assert_eq!(label(518.0), "518 kHz");
        assert_eq!(label(4209.5), "4209.5 kHz");
        assert_eq!(label(424.0), "424 kHz");
    }

    #[test]
    fn a_frequency_that_is_not_a_positive_number_is_refused() {
        assert_eq!(
            err("[p]\nfrequency = 0\n"),
            "frequency must be a positive number of kHz (for example 518), got 0.0"
        );
        assert!(err("[p]\nfrequency = -490\n").starts_with("frequency must be a positive number of kHz"));
        assert!(err("[p]\nfrequency = nan\n").starts_with("frequency must be a positive number of kHz"));
        assert!(err("[p]\nfrequency = inf\n").starts_with("frequency must be a positive number of kHz"));
        assert_eq!(err("[p]\nfrequency = \"518\"\n"), "frequency: expected float, got str ('518')");
        assert_eq!(err("[p]\nfrequency = true\n"), "frequency: expected float, got bool (True)");
        // The same check applies when the command line sets it afterwards.
        let p = Profile { frequency_khz: Some(-1.0), ..Profile::default() };
        assert!(p.validate().unwrap_err().starts_with("frequency must be a positive number"));
    }

    #[test]
    fn an_unlisted_frequency_gives_a_warning_but_is_used() {
        for known in [424.0, 486.0, 490.0, 518.0, 4209.5] {
            let p = Profile { frequency_khz: Some(known), ..Profile::default() };
            assert_eq!(p.frequency_warning(), None, "{known}");
        }
        assert_eq!(Profile::default().frequency_warning(), None);
        let p = Profile { frequency_khz: Some(4228.0), ..Profile::default() };
        assert!(p.validate().is_ok());
        let warning = p.frequency_warning().unwrap();
        assert!(warning.contains("4228 kHz"), "{warning}");
        assert!(warning.contains("424, 486, 490, 518, 4209.5 kHz"), "{warning}");
    }

    #[test]
    fn frequency_is_one_of_the_valid_keys() {
        assert!(valid_keys().contains(&"frequency"));
        assert!(err("[p]\nfreq = 5\n").contains("frequency"));
    }

    #[test]
    fn bandpass_is_off_by_default_and_can_be_switched_on() {
        assert!(!Profile::default().bandpass);
        assert!(valid_keys().contains(&"bandpass"));
        let off = load("[p]\n").unwrap();
        assert!(!off.profile.bandpass && !off.set_keys.contains(&"bandpass".to_string()));
        let on = load("[p]\nbandpass = true\n").unwrap();
        assert!(on.profile.bandpass && on.set_keys.contains(&"bandpass".to_string()));
        assert!(!load("[p]\nbandpass = false\n").unwrap().profile.bandpass);
        assert!(err("[p]\nbandpass = 1\n").contains("bandpass"));
        assert!(err("[p]\nbandpass = \"yes\"\n").contains("bandpass"));
    }

    #[test]
    fn strict_cr_lf_is_on_by_default_and_can_be_switched_off() {
        assert!(Profile::default().strict_cr_lf);
        assert!(valid_keys().contains(&"strict_cr_lf"));
        let unset = load("[p]\n").unwrap();
        assert!(unset.profile.strict_cr_lf && !unset.set_keys.contains(&"strict_cr_lf".to_string()));
        let off = load("[p]\nstrict_cr_lf = false\n").unwrap();
        assert!(!off.profile.strict_cr_lf && off.set_keys.contains(&"strict_cr_lf".to_string()));
        assert!(load("[p]\nstrict_cr_lf = true\n").unwrap().profile.strict_cr_lf);
        assert!(err("[p]\nstrict_cr_lf = 1\n").contains("strict_cr_lf"));
        assert!(err("[p]\nstrict_cr_lf = \"on\"\n").contains("strict_cr_lf"));
        // A misspelling is corrected to the real key.
        assert!(err("[p]\nstrict_crlf = true\n").contains("strict_cr_lf"));
    }

    #[test]
    fn bandpass_needs_a_centre_frequency_the_filter_can_use() {
        let message = err("[p]\nbandpass = true\ncentre_freq = 200\n");
        assert_eq!(
            message,
            "bandpass = true: the 400 Hz band-pass filter needs centre_freq to be between 300 and 23000 Hz, got 200"
        );
        // The tones themselves would be fine at 23500; the filter is what refuses it.
        assert!(err("[p]\nbandpass = true\ncentre_freq = 23500\n").starts_with("bandpass = true: "));
        // Without the filter, the same centre frequency is allowed.
        assert_eq!(load("[p]\ncentre_freq = 200\n").unwrap().profile.centre_freq, 200.0);
        assert!(load("[p]\nbandpass = true\ncentre_freq = 300\n").is_ok());
        assert!(load("[p]\nbandpass = true\ncentre_freq = 23000\n").is_ok());
        // The command line checks again after it changes the setting.
        let p = Profile { bandpass: true, centre_freq: 150.0, ..Profile::default() };
        assert!(p.validate().unwrap_err().starts_with("bandpass = true: "));
    }

    #[test]
    fn the_pass_band_is_described_around_the_centre_frequency() {
        assert_eq!(Profile::default().bandpass_range(), "1500 to 1900 Hz (400 Hz wide, around centre_freq)");
        let p = Profile { centre_freq: 1650.5, ..Profile::default() };
        assert_eq!(p.bandpass_range(), "1450.5 to 1850.5 Hz (400 Hz wide, around centre_freq)");
    }

    #[test]
    fn the_guide_documents_every_setting_once_and_only_those() {
        let mut documented: Vec<&str> = SETTING_DOCS.iter().map(|d| d.key).collect();
        let mut used: Vec<&str> = USED.iter().map(|&(k, _)| k).collect();
        documented.sort_unstable();
        used.sort_unstable();
        assert_eq!(documented, used);
        let defaults = Profile::default();
        let shown: Vec<String> = SETTING_DOCS.iter().map(|d| (d.default)(&defaults)).collect();
        assert!(shown.contains(&"1700.0".to_string()) && shown.contains(&"0.05".to_string()));
        assert!(shown.contains(&"48000".to_string()) && shown.contains(&"\"live\"".to_string()));
        let bandpass = SETTING_DOCS.iter().find(|d| d.key == "bandpass").expect("bandpass is not documented");
        assert_eq!((bandpass.default)(&defaults), "false");
    }
}
