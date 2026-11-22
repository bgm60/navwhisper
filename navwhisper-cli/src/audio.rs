//! Live audio input from a sound device, using the `cpal` library (WASAPI on
//! Windows).
//!
//! The sound card delivers audio on a thread of its own, through a callback
//! that must return quickly. The callback therefore only converts the audio
//! to mono `f32` and puts it on a channel; [`LiveSource::next_chunk`] takes
//! it off again on the main thread. That keeps everything that is not about
//! the sound card (waiting, stopping, errors) testable without one: the
//! tests make a [`LiveSource`] from a channel they fill themselves.

use crate::config::Device;
use crate::overrun::{self, OverrunReporter};
use crate::resample::Resampler;
use crate::source::AudioSource;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// How often a source that is waiting for audio looks at the stop flag.
const POLL: Duration = Duration::from_millis(100);

/// What the audio thread tells the main thread.
#[derive(Debug, PartialEq)]
pub enum Message {
    /// The next block of mono audio.
    Audio(Vec<f32>),
    /// The sound system had to discard some audio. Reported through an
    /// [`OverrunReporter`], so that a burst of them does not flood the console.
    Overrun,
    /// Something else went wrong that does not stop the decoding.
    Warning(String),
    /// The audio has stopped for good (the device was unplugged, say).
    Failed(String),
}

// ---------------------------------------------------------------------------
// Choosing a device
// ---------------------------------------------------------------------------

/// Added to the errors about the sound input that a newcomer meets when
/// starting: it points to the topic that explains them.
pub const AUDIO_HINT: &str = "(see: navwhisper --guide audio)";

/// Which of the input devices to use.
///
/// * nothing asked for: the system's default input device;
/// * a number (or text that is only a number, as in the Python program):
///   the position in the `--list-devices` list;
/// * other text: the one device whose name contains it, ignoring case. If
///   several do, a name that matches exactly wins; otherwise it is an error
///   that lists them.
pub fn choose_device(names: &[String], default: Option<usize>, wanted: Option<&Device>) -> Result<usize, String> {
    let wanted = match wanted {
        None => {
            return default.ok_or_else(|| {
                "there is no default audio input device (see --list-devices, and choose one with device = ...; \
                 or see: navwhisper --guide audio)"
                    .to_string()
            });
        }
        Some(Device::Index(i)) => return by_index(names.len(), *i),
        Some(Device::Name(text)) => text.trim(),
    };
    if let Ok(i) = wanted.parse::<i64>() {
        return by_index(names.len(), i);
    }
    let lower = wanted.to_lowercase();
    let matches: Vec<usize> = (0..names.len()).filter(|&i| names[i].to_lowercase().contains(&lower)).collect();
    match matches.as_slice() {
        [] => Err(format!("no audio input device has {wanted:?} in its name (see --list-devices)")),
        [only] => Ok(*only),
        several => {
            let exact: Vec<usize> = several.iter().copied().filter(|&i| names[i].to_lowercase() == lower).collect();
            if let [one] = exact.as_slice() {
                return Ok(*one);
            }
            let list: Vec<String> = several.iter().map(|&i| format!("{i}: {}", names[i])).collect();
            Err(format!(
                "{wanted:?} matches more than one audio input device ({}); \
                 use more of the name, or the number",
                list.join("; ")
            ))
        }
    }
}

fn by_index(count: usize, index: i64) -> Result<usize, String> {
    match usize::try_from(index) {
        Ok(i) if i < count => Ok(i),
        _ if count == 0 => Err(format!("device {index} does not exist: there are no audio input devices {AUDIO_HINT}")),
        _ if count == 1 => Err(format!(
            "device {index} does not exist: there is only one audio input device, number 0 (see --list-devices)"
        )),
        _ => Err(format!(
            "device {index} does not exist: the input devices are numbered 0 to {} (see --list-devices)",
            count - 1
        )),
    }
}

// ---------------------------------------------------------------------------
// Turning what the sound card delivers into mono f32
// ---------------------------------------------------------------------------

/// Converts interleaved samples of any type to `f32` and averages the
/// channels of each frame into `out`, in the same way (and the same
/// arithmetic) as the WAV reader does.
pub fn mix_to_mono<T: Copy>(data: &[T], channels: usize, convert: impl Fn(T) -> f32, out: &mut Vec<f32>) {
    let channels = channels.max(1);
    out.clear();
    out.reserve(data.len() / channels);
    for frame in data.chunks_exact(channels) {
        let mut sum = convert(frame[0]);
        for &sample in &frame[1..] {
            sum += convert(sample);
        }
        out.push(if channels == 1 { sum } else { sum / channels as f32 });
    }
}

// ---------------------------------------------------------------------------
// The source
// ---------------------------------------------------------------------------

/// Live audio. Ends (returns `Ok(None)`) when the stop flag is set.
pub struct LiveSource {
    description: String,
    /// The rate the device was opened at.
    rate: u32,
    /// Converts what the device delivers to 48 kHz (it passes it on
    /// unchanged when the device runs at 48 kHz).
    resampler: Resampler,
    messages: Receiver<Message>,
    stop: Arc<AtomicBool>,
    warn: Box<dyn Fn(&str)>,
    overruns: OverrunReporter,
    /// The time of day, replaceable so that tests need not wait for it.
    clock: Box<dyn Fn() -> SystemTime>,
    /// Keeps the sound card running; dropping it stops the capture.
    _stream: Option<cpal::Stream>,
}

impl LiveSource {
    /// A source fed from a channel, for tests.
    pub fn from_channel(
        description: &str,
        messages: Receiver<Message>,
        stop: Arc<AtomicBool>,
        warn: Box<dyn Fn(&str)>,
    ) -> Self {
        LiveSource {
            description: description.to_string(),
            rate: 48_000,
            resampler: Resampler::new(48_000).expect("48000 Hz needs no conversion"),
            messages,
            stop,
            warn,
            overruns: OverrunReporter::default(),
            clock: Box::new(SystemTime::now),
            _stream: None,
        }
    }

    /// Says that the audio arrives at `rate` Hz and is to be converted to 48 kHz.
    pub fn with_rate(mut self, rate: u32) -> Result<Self, String> {
        self.resampler = Resampler::new(rate)?;
        self.rate = rate;
        Ok(self)
    }

    /// Replaces the clock and the overrun window (for tests).
    #[cfg(test)]
    fn with_clock(mut self, clock: Box<dyn Fn() -> SystemTime>, window: Duration) -> Self {
        self.clock = clock;
        self.overruns = OverrunReporter::new(window);
        self
    }

    /// Opens the chosen input device at `rate` Hz and starts capturing.
    pub fn open(
        wanted: Option<&Device>,
        rate: u32,
        stop: Arc<AtomicBool>,
        warn: Box<dyn Fn(&str)>,
    ) -> Result<Self, String> {
        let resampler = Resampler::new(rate).map_err(|reason| format!("sample_rate = {rate}: {reason}"))?;
        let devices = InputDevices::find()?;
        let names: Vec<String> = devices.list.iter().map(|d| d.name.clone()).collect();
        let default = devices.list.iter().position(|d| d.is_default);
        let index = choose_device(&names, default, wanted)?;
        let device = &devices.list[index];
        let (sender, receiver) = mpsc::channel();
        let stream = build_stream(&device.device, &device.name, rate, sender)?;
        stream.play().map_err(|e| format!("cannot start audio input '{}': {e} {AUDIO_HINT}", device.name))?;
        Ok(LiveSource {
            description: format!("audio input {index}: {}", device.name),
            rate,
            resampler,
            messages: receiver,
            stop,
            warn,
            overruns: OverrunReporter::default(),
            clock: Box::new(SystemTime::now),
            _stream: Some(stream),
        })
    }

    fn report(&self, lines: impl IntoIterator<Item = String>) {
        for line in lines {
            (self.warn)(&line);
        }
    }

    /// Reports an overrun cluster that was still being counted.
    fn finish_overruns(&mut self) {
        let line = self.overruns.finish((self.clock)());
        self.report(line);
    }
}

impl AudioSource for LiveSource {
    fn description(&self) -> String {
        self.description.clone()
    }

    fn input_rate(&self) -> u32 {
        self.rate
    }

    fn next_chunk(&mut self) -> Result<Option<Vec<f32>>, String> {
        loop {
            if self.stop.load(Ordering::SeqCst) {
                self.finish_overruns();
                return Ok(None);
            }
            match self.messages.recv_timeout(POLL) {
                Ok(Message::Audio(samples)) => {
                    // Audio keeps arriving while the overruns are being counted, so the
                    // summary is due here as well as when the wait times out.
                    let due = self.overruns.tick((self.clock)());
                    self.report(due);
                    // The conversion is done here, not in the sound system's callback.
                    let converted = self.resampler.process(&samples);
                    if converted.is_empty() {
                        continue; // a very short piece: wait for more
                    }
                    return Ok(Some(converted));
                }
                Ok(Message::Overrun) => {
                    let lines = self.overruns.overrun((self.clock)());
                    self.report(lines);
                }
                Ok(Message::Warning(text)) => {
                    let line = format!("{}: warning: {text}", overrun::stamp((self.clock)()));
                    self.report([line]);
                }
                Ok(Message::Failed(text)) => {
                    self.finish_overruns();
                    return Err(text);
                }
                Err(RecvTimeoutError::Timeout) => {
                    let due = self.overruns.tick((self.clock)());
                    self.report(due);
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.finish_overruns();
                    return Err("the audio input stopped unexpectedly".to_string());
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Talking to the sound system (not testable without a sound card)
// ---------------------------------------------------------------------------

/// The sample rates that are listed for a device: the usual ones. A device
/// may well accept others, and `sample_rate` can ask for them.
pub const USUAL_RATES: [u32; 13] =
    [8_000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000];

/// Which of the usual rates fall inside any of the `(lowest, highest)` ranges.
pub fn usual_rates_in(ranges: &[(u32, u32)]) -> Vec<u32> {
    USUAL_RATES.into_iter().filter(|rate| ranges.iter().any(|&(low, high)| (low..=high).contains(rate))).collect()
}

/// A list of rates for a message, such as "44100, 48000, 96000 Hz".
pub fn rates_text(rates: &[u32]) -> String {
    let numbers: Vec<String> = rates.iter().map(u32::to_string).collect();
    format!("{} Hz", numbers.join(", "))
}

/// The reason an input cannot be used at `rate` Hz, with what would work.
/// `what` says which input, such as "the audio input 'Mic'".
pub fn cannot_record_message(what: &str, rate: u32, rates: &[u32]) -> String {
    if rates.is_empty() {
        format!("{what} cannot record at {rate} Hz, and none of the usual sample rates were found {AUDIO_HINT}")
    } else {
        format!(
            "{what} cannot record at {rate} Hz; it can record at {}. Set sample_rate to one of these, \
             or change the rate in the system's sound settings {AUDIO_HINT}",
            rates_text(rates)
        )
    }
}

/// One input device, as shown by `--list-devices`.
pub struct InputInfo {
    pub name: String,
    pub is_default: bool,
    /// Whether it can capture at the rate that was asked for.
    pub usable: bool,
    /// The usual sample rates it can capture at.
    pub rates: Vec<u32>,
}

struct FoundDevice {
    device: cpal::Device,
    name: String,
    is_default: bool,
}

struct InputDevices {
    list: Vec<FoundDevice>,
}

impl InputDevices {
    fn find() -> Result<Self, String> {
        let host = cpal::default_host();
        let default_id = host.default_input_device().and_then(|d| d.id().ok());
        let devices = host.input_devices().map_err(|e| format!("cannot list the audio input devices: {e} {AUDIO_HINT}"))?;
        let list = devices
            .map(|device| {
                let name = device.description().map(|d| d.name().to_string()).unwrap_or_else(|_| {
                    device.id().map_or_else(|_| "(unnamed device)".to_string(), |id| id.to_string())
                });
                let is_default = default_id.is_some() && device.id().ok() == default_id;
                FoundDevice { device, name, is_default }
            })
            .collect();
        Ok(InputDevices { list })
    }
}

/// The name of the audio system in use, for `--list-devices`.
pub fn host_name() -> String {
    cpal::default_host().id().name().to_string()
}

/// Every input device, in the order that `device = N` counts them.
pub fn list_devices(rate: u32) -> Result<Vec<InputInfo>, String> {
    Ok(InputDevices::find()?
        .list
        .iter()
        .map(|d| InputInfo {
            name: d.name.clone(),
            is_default: d.is_default,
            usable: pick_config(&d.device, rate).is_some(),
            rates: usual_rates_in(&supported_ranges(&d.device)),
        })
        .collect())
}

/// The `(lowest, highest)` sample rates of every configuration of the device
/// that has a usable sample format.
fn supported_ranges(device: &cpal::Device) -> Vec<(u32, u32)> {
    device
        .supported_input_configs()
        .map(|configs| {
            configs
                .filter(|range| format_rank(range.sample_format()).is_some())
                .map(|range| (range.min_sample_rate(), range.max_sample_rate()))
                .collect()
        })
        .unwrap_or_default()
}

/// How good a sample format is for us: lower is better, `None` is unusable.
fn format_rank(format: SampleFormat) -> Option<u8> {
    match format {
        SampleFormat::F32 => Some(0),
        SampleFormat::I32 => Some(1),
        SampleFormat::I16 => Some(2),
        SampleFormat::U16 => Some(3),
        SampleFormat::I8 => Some(4),
        _ => None,
    }
}

/// The device's configuration for `rate` Hz with the fewest channels and the
/// best sample format, if it has one.
fn pick_config(device: &cpal::Device, rate: u32) -> Option<cpal::SupportedStreamConfig> {
    device
        .supported_input_configs()
        .ok()?
        .filter(|range| range.contains_rate(rate))
        .filter_map(|range| format_rank(range.sample_format()).map(|rank| (range.channels(), rank, range)))
        .min_by_key(|&(channels, rank, _)| (channels, rank))
        .and_then(|(_, _, range)| range.try_with_sample_rate(rate))
}

/// How much audio the sound system may hold before it has to discard some:
/// a tenth of a second. The default is about 10 ms on Windows, so one slow
/// moment of the program (a disk write, say) is enough to lose audio.
const BUFFER_SECONDS: f64 = 0.1;

/// The buffer size to ask for. A device that states a minimum gets at least
/// that. A stated maximum is deliberately ignored: on Windows the "range" is
/// only the length of one processing period, and a bigger buffer is fine.
/// If a device does refuse, [`build_stream`] falls back to its own default.
fn buffer_request(supported: &cpal::SupportedBufferSize, rate: u32) -> cpal::BufferSize {
    let wanted = (f64::from(rate) * BUFFER_SECONDS).round() as cpal::FrameCount;
    match supported {
        cpal::SupportedBufferSize::Range { min, .. } => cpal::BufferSize::Fixed(wanted.max(*min)),
        cpal::SupportedBufferSize::Unknown => cpal::BufferSize::Fixed(wanted),
    }
}

fn build_stream(device: &cpal::Device, name: &str, rate: u32, sender: Sender<Message>) -> Result<cpal::Stream, String> {
    let config = pick_config(device, rate).ok_or_else(|| {
        cannot_record_message(&format!("the audio input '{name}'"), rate, &usual_rates_in(&supported_ranges(device)))
    })?;
    let channels = usize::from(config.channels());
    let format = config.sample_format();
    let mut large = config.config();
    large.buffer_size = buffer_request(config.buffer_size(), rate);
    // The large buffer first; if the device refuses it, the device's own default.
    let first = build_for_format(device, name, format, large, channels, sender.clone());
    match first {
        Ok(stream) => Ok(stream),
        Err(_) => build_for_format(device, name, format, config.config(), channels, sender),
    }
}

fn build_for_format(
    device: &cpal::Device,
    name: &str,
    format: SampleFormat,
    stream_config: cpal::StreamConfig,
    channels: usize,
    sender: Sender<Message>,
) -> Result<cpal::Stream, String> {
    let result = match format {
        SampleFormat::F32 => build::<f32>(device, stream_config, channels, sender),
        SampleFormat::I32 => build::<i32>(device, stream_config, channels, sender),
        SampleFormat::I16 => build::<i16>(device, stream_config, channels, sender),
        SampleFormat::U16 => build::<u16>(device, stream_config, channels, sender),
        SampleFormat::I8 => build::<i8>(device, stream_config, channels, sender),
        other => return Err(format!("the audio input '{name}' uses the sample format {other}, which is not supported {AUDIO_HINT}")),
    };
    result.map_err(|e| format!("cannot open the audio input '{name}': {e} {AUDIO_HINT}"))
}

/// Builds the input stream for one sample type.
fn build<T>(device: &cpal::Device, config: cpal::StreamConfig, channels: usize, sender: Sender<Message>) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + Copy,
    f32: FromSample<T>,
{
    let errors = sender.clone();
    let mut mono = Vec::new();
    device.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            mix_to_mono(data, channels, f32::from_sample, &mut mono);
            // If the receiver has gone the program is ending, so a failed send is fine.
            let _ = sender.send(Message::Audio(mono.clone()));
        },
        move |error: cpal::Error| {
            let _ = errors.send(classify(&error));
        },
        None,
    )
}

/// Decides whether a stream error stops the decoding. Hiccups are warnings;
/// anything else, including the device being unplugged, is fatal.
fn classify(error: &cpal::Error) -> Message {
    use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
    match error.kind() {
        Xrun => Message::Overrun,
        DeviceChanged | RealtimeDenied => Message::Warning(error.to_string()),
        _ => Message::Failed(format!("the audio input failed: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::thread;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn devices() -> Vec<String> {
        names(&["Microphone (USB Audio CODEC)", "Line In (Realtek HD Audio)", "Stereo Mix (Realtek HD Audio)"])
    }

    fn name(text: &str) -> Device {
        Device::Name(text.to_string())
    }

    // --- choose_device -----------------------------------------------------

    #[test]
    fn no_choice_means_the_default_device() {
        assert_eq!(choose_device(&devices(), Some(1), None), Ok(1));
        let error = choose_device(&devices(), None, None).unwrap_err();
        assert!(error.contains("no default audio input device"), "{error}");
    }

    #[test]
    fn with_one_input_the_message_says_so_instead_of_a_range() {
        let error = by_index(1, 5).unwrap_err();
        assert_eq!(error, "device 5 does not exist: there is only one audio input device, number 0 (see --list-devices)");
        assert_eq!(by_index(1, 0), Ok(0));
        assert!(by_index(1, -1).unwrap_err().contains("only one audio input device"));
    }

    #[test]
    fn every_error_met_when_opening_the_input_carries_the_hint() {
        // These need a sound system to produce, so the source is checked instead.
        // (The needles are put together from pieces so that this test does not find itself.)
        let source = include_str!("audio.rs");
        let with_detail = ["{e} ", "{AUDIO_HINT}"].concat();
        assert_eq!(source.matches(&with_detail).count(), 3, "cannot list, open and start");
        let format_hint = ["is not supported ", "{AUDIO_HINT}"].concat();
        assert_eq!(source.matches(&format_hint).count(), 1, "the sample format");
    }

    #[test]
    fn the_startup_errors_point_to_the_audio_topic() {
        assert_eq!(AUDIO_HINT, "(see: navwhisper --guide audio)");
        assert!(by_index(0, 0).unwrap_err().ends_with(AUDIO_HINT));
        assert!(choose_device(&[], None, None).unwrap_err().contains("navwhisper --guide audio"));
    }

    #[test]
    fn a_number_picks_a_position_in_the_list() {
        assert_eq!(choose_device(&devices(), None, Some(&Device::Index(0))), Ok(0));
        assert_eq!(choose_device(&devices(), None, Some(&Device::Index(2))), Ok(2));
        let error = choose_device(&devices(), None, Some(&Device::Index(3))).unwrap_err();
        assert_eq!(error, "device 3 does not exist: the input devices are numbered 0 to 2 (see --list-devices)");
        assert!(choose_device(&devices(), None, Some(&Device::Index(-1))).is_err());
        let error = choose_device(&[], None, Some(&Device::Index(0))).unwrap_err();
        assert_eq!(error, "device 0 does not exist: there are no audio input devices (see: navwhisper --guide audio)");
    }

    #[test]
    fn text_that_is_only_a_number_is_a_position_as_in_python() {
        assert_eq!(choose_device(&devices(), None, Some(&name("2"))), Ok(2));
        assert_eq!(choose_device(&devices(), None, Some(&name(" 1 "))), Ok(1));
        assert!(choose_device(&devices(), None, Some(&name("7"))).unwrap_err().contains("does not exist"));
    }

    #[test]
    fn part_of_a_name_matches_ignoring_case() {
        assert_eq!(choose_device(&devices(), None, Some(&name("usb audio"))), Ok(0));
        assert_eq!(choose_device(&devices(), None, Some(&name("LINE IN"))), Ok(1));
        assert_eq!(choose_device(&devices(), None, Some(&name("stereo"))), Ok(2));
    }

    #[test]
    fn a_name_that_matches_nothing_is_an_error() {
        let error = choose_device(&devices(), None, Some(&name("bluetooth"))).unwrap_err();
        assert_eq!(error, "no audio input device has \"bluetooth\" in its name (see --list-devices)");
    }

    #[test]
    fn a_name_that_matches_several_is_an_error_that_lists_them() {
        let error = choose_device(&devices(), None, Some(&name("realtek"))).unwrap_err();
        assert!(error.contains("matches more than one"), "{error}");
        assert!(error.contains("1: Line In (Realtek HD Audio)") && error.contains("2: Stereo Mix"), "{error}");
        assert!(!error.contains("USB"), "{error}");
    }

    #[test]
    fn an_exact_name_wins_over_longer_names_that_contain_it() {
        let list = names(&["USB Audio", "USB Audio #2"]);
        assert_eq!(choose_device(&list, None, Some(&name("usb audio"))), Ok(0));
        assert!(choose_device(&list, None, Some(&name("usb"))).is_err());
    }

    // --- mix_to_mono ---------------------------------------------------------

    #[test]
    fn mono_audio_passes_through_unchanged() {
        let mut out = Vec::new();
        mix_to_mono(&[0.25_f32, -0.5, 1.0], 1, |x| x, &mut out);
        assert_eq!(out, [0.25, -0.5, 1.0]);
    }

    #[test]
    fn channels_are_averaged_frame_by_frame() {
        let mut out = Vec::new();
        mix_to_mono(&[1.0_f32, 0.0, 0.5, 0.5, -1.0, 1.0], 2, |x| x, &mut out);
        assert_eq!(out, [0.5, 0.5, 0.0]);
        mix_to_mono(&[0.3_f32, 0.6, 0.9], 3, |x| x, &mut out);
        assert_eq!(out, [(0.3_f32 + 0.6 + 0.9) / 3.0], "the sum is made in f32, like the WAV reader's");
    }

    #[test]
    fn a_partial_frame_at_the_end_is_dropped() {
        let mut out = Vec::new();
        mix_to_mono(&[1.0_f32, 1.0, 1.0, 1.0, 9.0], 2, |x| x, &mut out);
        assert_eq!(out, [1.0, 1.0]);
    }

    #[test]
    fn integer_samples_are_scaled_like_the_wav_reader_scales_them() {
        let mut out = Vec::new();
        mix_to_mono(&[i16::MIN, 16384, i16::MAX], 1, f32::from_sample, &mut out);
        assert_eq!(out, [-1.0, 0.5, i16::MAX as f32 / 32768.0]);
        mix_to_mono(&[0_u16, 32768, 49152], 1, f32::from_sample, &mut out);
        assert_eq!(out, [-1.0, 0.0, 0.5]);
    }

    // --- LiveSource ----------------------------------------------------------

    fn source(rx: Receiver<Message>, stop: &Arc<AtomicBool>) -> (LiveSource, Rc<RefCell<Vec<String>>>) {
        let warnings = Rc::new(RefCell::new(Vec::new()));
        let seen = Rc::clone(&warnings);
        let warn = Box::new(move |text: &str| seen.borrow_mut().push(text.to_string()));
        (LiveSource::from_channel("test input", rx, Arc::clone(stop), warn), warnings)
    }

    #[test]
    fn audio_comes_out_in_the_order_it_went_in() {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (mut live, _) = source(rx, &stop);
        tx.send(Message::Audio(vec![1.0, 2.0])).unwrap();
        tx.send(Message::Audio(vec![3.0])).unwrap();
        assert_eq!(live.description(), "test input");
        assert_eq!(live.next_chunk(), Ok(Some(vec![1.0, 2.0])));
        assert_eq!(live.next_chunk(), Ok(Some(vec![3.0])));
    }

    /// A 1700 Hz tone at `rate`, samples `from` to `from + n`.
    fn tone(rate: u32, from: usize, n: usize) -> Vec<f32> {
        (from..from + n)
            .map(|i| (0.5 * (2.0 * std::f64::consts::PI * 1700.0 * i as f64 / f64::from(rate)).sin()) as f32)
            .collect()
    }

    /// Sends `total` samples of the tone in pieces of the given sizes, then an
    /// error to end with, and collects everything that comes out.
    fn converted_through_a_live_source(rate: u32, total: usize, sizes: &[usize]) -> Vec<Vec<f32>> {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (live, _) = source(rx, &stop);
        let mut live = live.with_rate(rate).unwrap();
        assert_eq!(live.input_rate(), rate);
        let (mut at, mut k) = (0, 0);
        while at < total {
            let size = sizes[k % sizes.len()].min(total - at);
            tx.send(Message::Audio(tone(rate, at, size))).unwrap();
            at += size;
            k += 1;
        }
        tx.send(Message::Failed("the end".into())).unwrap();
        let mut chunks = Vec::new();
        loop {
            match live.next_chunk() {
                Ok(Some(chunk)) => chunks.push(chunk),
                Err(error) => {
                    assert_eq!(error, "the end");
                    break;
                }
                Ok(None) => panic!("the source ended early"),
            }
        }
        chunks
    }

    #[test]
    fn audio_at_another_rate_comes_out_at_48000_exactly_as_the_resampler_makes_it() {
        for (rate, sizes) in [(44_100u32, vec![441usize, 1, 1, 333, 4410]), (96_000, vec![960, 7, 1, 1]), (8_000, vec![80, 1, 3])] {
            let chunks = converted_through_a_live_source(rate, rate as usize, &sizes);
            assert!(chunks.iter().all(|c| !c.is_empty()), "{rate} Hz: an empty chunk was handed on");
            let out: Vec<f32> = chunks.concat();
            let reference = crate::resample::Resampler::new(rate).unwrap().process(&tone(rate, 0, rate as usize));
            assert_eq!(out, reference, "{rate} Hz: the chunking must not change the audio");
            // About a second of audio at 48000 Hz (a few samples are still held back).
            assert!(out.len() > 47_000 && out.len() <= 48_000, "{rate} Hz: {} samples", out.len());
            // The tone is still 1700 Hz and in step with the exact sine.
            let worst = (2_000..out.len())
                .map(|k| (f64::from(out[k]) - 0.5 * (2.0 * std::f64::consts::PI * 1700.0 * k as f64 / 48_000.0).sin()).abs())
                .fold(0.0, f64::max);
            assert!(worst < 2.0e-4, "{rate} Hz: largest error {worst:.2e}");
        }
    }

    #[test]
    fn a_device_at_48000_is_not_converted() {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (live, _) = source(rx, &stop);
        let mut live = live.with_rate(48_000).unwrap();
        tx.send(Message::Audio(vec![0.25, -0.5, 0.75])).unwrap();
        assert_eq!(live.next_chunk(), Ok(Some(vec![0.25, -0.5, 0.75])));
        assert_eq!(live.input_rate(), 48_000);
    }

    #[test]
    fn a_rate_that_cannot_be_converted_is_refused_when_it_is_set() {
        let (_tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (live, _) = source(rx, &stop);
        let error = live.with_rate(4_000).err().expect("should be refused");
        assert!(error.contains("4000 Hz") && error.contains("not supported"), "{error}");
    }

    #[test]
    fn a_stop_request_still_ends_a_converting_source() {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (live, _) = source(rx, &stop);
        let mut live = live.with_rate(44_100).unwrap();
        tx.send(Message::Audio(tone(44_100, 0, 4_410))).unwrap();
        assert!(live.next_chunk().unwrap().is_some());
        stop.store(true, Ordering::SeqCst);
        assert_eq!(live.next_chunk(), Ok(None));
    }

    #[test]
    fn the_usual_rates_a_device_offers_are_found_from_its_ranges() {
        assert_eq!(usual_rates_in(&[(48_000, 48_000)]), [48_000]);
        assert_eq!(usual_rates_in(&[(44_100, 44_100), (96_000, 96_000)]), [44_100, 96_000]);
        assert_eq!(usual_rates_in(&[(8_000, 192_000)]), USUAL_RATES);
        assert_eq!(usual_rates_in(&[(44_000, 48_100)]), [44_100, 48_000]);
        assert_eq!(usual_rates_in(&[(1, 7_999), (200_000, 400_000)]), Vec::<u32>::new());
        assert_eq!(usual_rates_in(&[]), Vec::<u32>::new());
        // The list is in order, and every rate in it can be converted.
        assert!(USUAL_RATES.windows(2).all(|w| w[0] < w[1]));
        assert!(USUAL_RATES.iter().all(|&rate| crate::resample::check_rate(rate).is_ok()));
    }

    #[test]
    fn the_refusal_names_the_rates_that_would_work() {
        assert_eq!(rates_text(&[44_100, 48_000, 96_000]), "44100, 48000, 96000 Hz");
        let message = cannot_record_message("the audio input 'Mic'", 44_100, &[48_000, 96_000]);
        assert_eq!(
            message,
            "the audio input 'Mic' cannot record at 44100 Hz; it can record at 48000, 96000 Hz. Set sample_rate to \
             one of these, or change the rate in the system's sound settings (see: navwhisper --guide audio)"
        );
        let none = cannot_record_message("the audio input 'Mic'", 44_100, &[]);
        assert!(none.contains("none of the usual sample rates were found") && none.ends_with(AUDIO_HINT), "{none}");
    }

    /// 2026-10-18 17:36:36 UTC, as the tests' clock shows it at `seconds` = 0.
    fn clock_at(seconds: &Rc<std::cell::Cell<u64>>) -> Box<dyn Fn() -> SystemTime> {
        let seconds = Rc::clone(seconds);
        Box::new(move || {
            std::time::UNIX_EPOCH
                + Duration::from_micros(crate::testutil::START_MICROS)
                + Duration::from_secs(seconds.get())
        })
    }

    #[test]
    fn other_warnings_get_the_time_and_the_audio_after_them_still_arrives() {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (live, warnings) = source(rx, &stop);
        let now = Rc::new(std::cell::Cell::new(0));
        let mut live = live.with_clock(clock_at(&now), Duration::from_secs(60));
        tx.send(Message::Warning("the device changed".into())).unwrap();
        tx.send(Message::Warning("again".into())).unwrap();
        tx.send(Message::Audio(vec![0.5])).unwrap();
        assert_eq!(live.next_chunk(), Ok(Some(vec![0.5])));
        assert_eq!(
            *warnings.borrow(),
            ["2026-10-18 17:36:36 UTC: warning: the device changed", "2026-10-18 17:36:36 UTC: warning: again"]
        );
    }

    #[test]
    fn a_burst_of_overruns_gives_one_warning_and_then_one_summary() {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (live, warnings) = source(rx, &stop);
        let now = Rc::new(std::cell::Cell::new(0));
        let mut live = live.with_clock(clock_at(&now), Duration::from_secs(60));
        for _ in 0..4 {
            tx.send(Message::Overrun).unwrap();
        }
        tx.send(Message::Audio(vec![1.0])).unwrap();
        assert_eq!(live.next_chunk(), Ok(Some(vec![1.0])));
        assert_eq!(
            *warnings.borrow(),
            ["2026-10-18 17:36:36 UTC: warning: audio buffer overrun: some audio may have been lost"]
        );
        now.set(61);
        tx.send(Message::Audio(vec![2.0])).unwrap();
        assert_eq!(live.next_chunk(), Ok(Some(vec![2.0])));
        assert_eq!(warnings.borrow().len(), 2);
        assert_eq!(warnings.borrow()[1], "2026-10-18 17:37:37 UTC: warning: audio buffer overrun: 3 more in the last 61 s");
    }

    #[test]
    fn a_summary_appears_while_waiting_for_audio_that_does_not_come() {
        // The clock jumps 20 s every time it is read, so a minute passes within a few polls.
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (live, warnings) = source(rx, &stop);
        let now = Rc::new(std::cell::Cell::new(0));
        let ticking = Rc::clone(&now);
        let clock = clock_at(&now);
        let advancing: Box<dyn Fn() -> SystemTime> = Box::new(move || {
            ticking.set(ticking.get() + 20);
            clock()
        });
        let mut live = live.with_clock(advancing, Duration::from_secs(60));
        tx.send(Message::Overrun).unwrap();
        tx.send(Message::Overrun).unwrap();
        let sender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(600));
            tx.send(Message::Warning("marker".into())).unwrap();
            tx.send(Message::Failed("end".into())).unwrap();
        });
        assert_eq!(live.next_chunk(), Err("end".to_string()));
        sender.join().unwrap();
        let seen = warnings.borrow();
        assert_eq!(seen.len(), 3, "{seen:?}");
        assert!(seen[1].contains("1 more in the last"), "the summary must come before the later warning: {seen:?}");
        assert!(seen[2].ends_with("warning: marker"), "{seen:?}");
    }

    #[test]
    fn overruns_still_being_counted_are_reported_when_decoding_stops() {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (live, warnings) = source(rx, &stop);
        let now = Rc::new(std::cell::Cell::new(0));
        let mut live = live.with_clock(clock_at(&now), Duration::from_secs(60));
        for _ in 0..3 {
            tx.send(Message::Overrun).unwrap();
        }
        tx.send(Message::Audio(vec![1.0])).unwrap();
        assert_eq!(live.next_chunk(), Ok(Some(vec![1.0])));
        now.set(10);
        stop.store(true, Ordering::SeqCst);
        assert_eq!(live.next_chunk(), Ok(None));
        let seen = warnings.borrow();
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert_eq!(seen[1], "2026-10-18 17:36:46 UTC: warning: audio buffer overrun: 2 more in the last 10 s");
    }

    #[test]
    fn a_failure_ends_the_audio_with_an_error() {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (mut live, _) = source(rx, &stop);
        tx.send(Message::Audio(vec![1.0])).unwrap();
        tx.send(Message::Failed("the audio input failed: unplugged".into())).unwrap();
        assert_eq!(live.next_chunk(), Ok(Some(vec![1.0])), "audio before the failure is kept");
        assert_eq!(live.next_chunk(), Err("the audio input failed: unplugged".to_string()));
    }

    #[test]
    fn a_vanished_audio_thread_is_an_error_not_a_hang() {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (mut live, _) = source(rx, &stop);
        drop(tx);
        assert_eq!(live.next_chunk(), Err("the audio input stopped unexpectedly".to_string()));
    }

    #[test]
    fn a_stop_request_ends_a_wait_for_audio() {
        let (tx, rx) = mpsc::channel::<Message>();
        let stop = Arc::new(AtomicBool::new(false));
        let (mut live, _) = source(rx, &stop);
        let raise = Arc::clone(&stop);
        let helper = thread::spawn(move || {
            thread::sleep(Duration::from_millis(250));
            raise.store(true, Ordering::SeqCst);
        });
        let started = std::time::Instant::now();
        assert_eq!(live.next_chunk(), Ok(None), "no audio arrives, and the stop ends the wait");
        assert!(started.elapsed() < Duration::from_secs(2), "the wait must end soon after the stop");
        helper.join().unwrap();
        drop(tx);
    }

    #[test]
    fn a_stop_wins_over_audio_that_is_waiting() {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(true));
        let (mut live, _) = source(rx, &stop);
        tx.send(Message::Audio(vec![1.0])).unwrap();
        assert_eq!(live.next_chunk(), Ok(None));
    }

    // --- buffer size -----------------------------------------------------------

    #[test]
    fn the_buffer_asked_for_is_a_tenth_of_a_second() {
        use cpal::{BufferSize::Fixed, SupportedBufferSize::{Range, Unknown}};
        assert_eq!(buffer_request(&Unknown, 48_000), Fixed(4800));
        assert_eq!(buffer_request(&Range { min: 64, max: 8192 }, 48_000), Fixed(4800));
        assert_eq!(buffer_request(&Range { min: 9600, max: 96_000 }, 48_000), Fixed(9600), "never below the minimum");
        assert_eq!(buffer_request(&Unknown, 44_100), Fixed(4410));
    }

    #[test]
    fn a_stated_maximum_does_not_shrink_the_request() {
        // On Windows the reported range is just one 480-frame period.
        let windows_style = cpal::SupportedBufferSize::Range { min: 480, max: 480 };
        assert_eq!(buffer_request(&windows_style, 48_000), cpal::BufferSize::Fixed(4800));
    }

    // --- stream errors ---------------------------------------------------------

    #[test]
    fn hiccups_are_warnings_and_everything_else_is_fatal() {
        let xrun = cpal::Error::from(cpal::ErrorKind::Xrun);
        assert_eq!(classify(&xrun), Message::Overrun);
        let moved = cpal::Error::from(cpal::ErrorKind::DeviceChanged);
        assert!(matches!(classify(&moved), Message::Warning(_)));
        let gone = cpal::Error::from(cpal::ErrorKind::DeviceNotAvailable);
        assert!(matches!(classify(&gone), Message::Failed(text) if text.starts_with("the audio input failed")));
        let other = cpal::Error::from(cpal::ErrorKind::BackendError);
        assert!(matches!(classify(&other), Message::Failed(_)));
    }

    #[test]
    fn only_the_formats_with_a_conversion_are_ranked() {
        assert!(format_rank(SampleFormat::F32) < format_rank(SampleFormat::I16));
        assert_eq!(format_rank(SampleFormat::F64), None);
        assert_eq!(format_rank(SampleFormat::I64), None);
    }
}
