//! The whole chain from audio to line events:
//!
//! ```text
//! audio -> Demodulator -> bit decisions -> SoftLock -> characters -> LineAssembler -> outputs
//!                              |
//!                              +-> QualityMeter (read when a line starts)
//! ```
//!
//! `navwhisper-core` has a `Decoder` that joins the first three stages, but it
//! hands back a whole chunk's worth of results at once. This program needs
//! the quality reading *as it was when each character came out*, so the
//! pieces are driven here one bit decision at a time, exactly as the
//! Python session does: update the meter with the bit, give the bit to the
//! lock, and handle any characters that result.

use crate::bandpass::Bandpass;
use crate::lines::LineAssembler;
use crate::quality::{DEFAULT_WINDOW, QualityMeter};
use navwhisper_core::bitsync::DEFAULT_LOOP_GAIN;
use navwhisper_core::demod::Demodulator;
use navwhisper_core::frontend::FrontEndConfig;
use navwhisper_core::params::SoftLockParams;
use navwhisper_core::softlock::{LockEvent, SoftLock};

pub struct Pipeline {
    /// The optional band-pass filter in front of the decoder.
    bandpass: Option<Bandpass>,
    demodulator: Demodulator,
    lock: SoftLock,
    meter: QualityMeter,
    assembler: LineAssembler,
    /// The release count of the last character seen. When it changes, the
    /// lock was released in between, and the line in progress is ended.
    releases: usize,
}

impl Pipeline {
    pub fn new(
        config: &FrontEndConfig,
        loop_gain: f64,
        params: SoftLockParams,
        quality_window: usize,
        assembler: LineAssembler,
    ) -> Self {
        Pipeline {
            bandpass: None,
            demodulator: Demodulator::new(config, loop_gain),
            lock: SoftLock::new(params),
            meter: QualityMeter::new(quality_window),
            assembler,
            releases: 0,
        }
    }

    /// The settings the Python decoder uses by default.
    pub fn with_defaults(assembler: LineAssembler) -> Self {
        Pipeline::new(
            &FrontEndConfig::default(),
            DEFAULT_LOOP_GAIN,
            SoftLockParams::default(),
            DEFAULT_WINDOW,
            assembler,
        )
    }

    /// Puts the 400 Hz band-pass filter, centred on `centre_hz`, in front of
    /// the decoder. Fails if the centre frequency is out of the filter's range.
    pub fn with_bandpass(mut self, centre_hz: f64) -> Result<Self, String> {
        self.bandpass = Some(Bandpass::new(centre_hz)?);
        Ok(self)
    }

    /// Feeds in the next chunk of audio (mono, `f32`, any length).
    pub fn push(&mut self, chunk: &[f32]) {
        match self.bandpass.as_mut() {
            Some(filter) => {
                let filtered = filter.process(chunk);
                self.decode(&filtered);
            }
            None => self.decode(chunk),
        }
    }

    fn decode(&mut self, chunk: &[f32]) {
        for decision in self.demodulator.push(chunk) {
            self.meter.update(decision.confidence);
            for event in self.lock.push(decision.soft_value) {
                self.handle(event);
            }
        }
    }

    /// Call at the end of the audio: releases the characters still held
    /// back, ends the last line and closes the outputs.
    pub fn finish(&mut self) {
        // The end of the audio is still inside the filter, if there is one.
        if let Some(filter) = self.bandpass.as_mut() {
            let tail = filter.finish();
            self.decode(&tail);
        }
        for event in self.lock.finish() {
            self.handle(event);
        }
        self.assembler.close();
    }

    /// The current signal quality reading, 0 to 99.
    pub fn quality(&self) -> u8 {
        self.meter.level()
    }

    /// True while the decoder holds a lock on a signal.
    pub fn is_locked(&self) -> bool {
        self.lock.is_locked()
    }

    fn handle(&mut self, event: LockEvent) {
        if event.releases != self.releases {
            // The lock was released since the last character: end the line
            // in progress, so the next text starts a fresh one.
            self.releases = event.releases;
            self.assembler.end_line();
        }
        let meter = &self.meter;
        self.assembler.feed(event.ch, || meter.level());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{self, Recorder};
    use std::cell::RefCell;
    use std::rc::Rc;

    /// Decodes a whole signal in chunks of `chunk_len` and returns the line
    /// events as rows of text (without the final "close" row).
    fn run(samples: &[f32], chunk_len: usize) -> Vec<String> {
        let rows = Rc::new(RefCell::new(Vec::new()));
        let mut pipeline =
            Pipeline::with_defaults(LineAssembler::new(vec![Box::new(Recorder::new(&rows))]));
        for chunk in samples.chunks(chunk_len) {
            pipeline.push(chunk);
        }
        pipeline.finish();
        let mut rows = rows.borrow().clone();
        assert_eq!(rows.pop().as_deref(), Some("close"), "the output should be closed last");
        rows
    }

    /// The text a recording decodes to, from the first ZCZC on, with the line
    /// ends and the line-start markers left out.
    fn text_from_zczc(samples: &[f32], bandpass: bool, chunk_len: usize) -> String {
        let rows = Rc::new(RefCell::new(Vec::new()));
        let mut pipeline = Pipeline::with_defaults(LineAssembler::new(vec![Box::new(Recorder::new(&rows))]));
        if bandpass {
            pipeline = pipeline.with_bandpass(1700.0).unwrap();
        }
        for chunk in samples.chunks(chunk_len) {
            pipeline.push(chunk);
        }
        pipeline.finish();
        let text: String = rows
            .borrow()
            .iter()
            .filter_map(|row| row.strip_prefix("W,"))
            .map(|code| char::from_u32(code.parse().unwrap()).unwrap())
            .filter(|c| *c != '\r' && *c != '\n')
            .collect();
        text.find("ZCZC").map(|at| text[at..].to_string()).unwrap_or_default()
    }

    #[test]
    fn a_clean_recording_decodes_to_the_same_text_with_the_filter_on() {
        // These recordings are strong enough that the filter must not change
        // what is decoded, apart from a few characters. The first one is
        // exactly the same, the end of the recording included.
        let read = |set: &str| testutil::read_wav(&testutil::vector_path(set, "input.wav"));
        for (set, allowed) in [("synth_clean_seed2", 0), ("synth_fade_snr15", 4), ("synth_snr10_seed1", 6), ("real_clip1", 8)] {
            let samples = read(set);
            let off = text_from_zczc(&samples, false, 4096);
            let on = text_from_zczc(&samples, true, 4096);
            assert!(off.len() > 150, "{set}: only {} characters", off.len());
            let differences = crate::config::edit_distance(&off, &on);
            assert!(differences <= allowed, "{set}: {differences} differences\n off: {off}\n on:  {on}");
        }
    }

    #[test]
    fn the_last_audio_before_the_end_is_decoded_with_the_filter_on() {
        // Cut a clean recording off at many points. The last character
        // before the cut is only as complete as the audio that reaches the
        // decoder, so if the end of the audio stayed inside the filter, the
        // filtered decode would lose characters that the unfiltered one gets.
        let samples = testutil::read_wav(&testutil::vector_path("synth_clean_seed2", "input.wav"));
        let mut cuts = 0;
        for k in 0..16 {
            let cut = 700_000 + k * 331;
            assert!(cut < samples.len());
            let off = text_from_zczc(&samples[..cut], false, 4096);
            let on = text_from_zczc(&samples[..cut], true, 4096);
            assert!(off.len() > 30, "cut {cut}: only {} characters", off.len());
            assert_eq!(off, on, "cut after {cut} samples");
            cuts += 1;
        }
        assert_eq!(cuts, 16);
    }

    #[test]
    fn the_filter_is_really_in_the_path_and_changes_a_noisy_decode() {
        // A recording with a lot of noise between its messages: the filter
        // must change what comes out of that, or it is not being applied.
        let samples = testutil::read_wav(&testutil::vector_path("scen_idle_gap", "input.wav"));
        let off = text_from_zczc(&samples, false, 4096);
        let on = text_from_zczc(&samples, true, 4096);
        assert_ne!(off, on);
        // But the first message is still read.
        assert!(on.contains("OFFSHORE FORECAST AREA BUOY"), "{on}");
    }

    #[test]
    fn the_filtered_decode_does_not_depend_on_the_chunk_size() {
        let samples = testutil::read_wav(&testutil::vector_path("scen_two_messages", "input.wav"));
        let whole = text_from_zczc(&samples, true, 4096);
        for chunk_len in [97, 4800, 48_000] {
            assert_eq!(text_from_zczc(&samples, true, chunk_len), whole, "chunks of {chunk_len}");
        }
    }

    #[test]
    fn a_centre_frequency_the_filter_cannot_use_is_an_error_not_a_panic() {
        let assembler = || LineAssembler::new(vec![]);
        assert!(Pipeline::with_defaults(assembler()).with_bandpass(1700.0).is_ok());
        let message = Pipeline::with_defaults(assembler()).with_bandpass(100.0).err().expect("100 Hz was accepted");
        assert!(message.contains("centre_freq") && message.contains("300"), "{message}");
    }

    #[test]
    fn without_the_filter_nothing_is_changed() {
        // The same as the main test below, with the filter explicitly off.
        let samples = testutil::read_wav(&testutil::vector_path("synth_clean_seed2", "input.wav"));
        let plain = run(&samples, 4096);
        let rows = Rc::new(RefCell::new(Vec::new()));
        let mut pipeline = Pipeline::with_defaults(LineAssembler::new(vec![Box::new(Recorder::new(&rows))]));
        assert!(pipeline.bandpass.is_none());
        for chunk in samples.chunks(4096) {
            pipeline.push(chunk);
        }
        pipeline.finish();
        let mut rows = rows.borrow().clone();
        rows.pop();
        assert_eq!(rows, plain);
    }

    /// The main test: every line start (with its quality reading), every
    /// character and every line end must match what the Python decoder sent
    /// to its outputs, for every recording.
    #[test]
    fn line_events_match_python_for_every_recording() {
        let sets = testutil::sets_with("lines.csv");
        assert!(sets.len() >= 10, "too few sets: {}", sets.len());
        for set in sets {
            let samples = testutil::read_wav(&testutil::vector_path(&set, "input.wav"));
            let got = run(&samples, 4096);
            let want = testutil::read_line_events(&set);
            assert_eq!(got.len(), want.len(), "{set}: number of events");
            for (k, (g, w)) in got.iter().zip(&want).enumerate() {
                assert_eq!(g, w, "{set}: event {k}");
            }
            let lines = want.iter().filter(|row| row.as_str() == "E").count();
            println!("{set}: {} events, {lines} lines, identical to Python", want.len());
        }
    }

    #[test]
    fn the_chunk_size_does_not_change_the_lines() {
        // real_clip1 locks and loses its lock; scen_two_messages breaks a line at a release.
        for set in ["real_clip1", "scen_two_messages"] {
            let samples = testutil::read_wav(&testutil::vector_path(set, "input.wav"));
            let reference = run(&samples, 4096);
            assert!(reference.len() > 20, "{set}: no text decoded");
            for chunk_len in [7, 777, 48_000, samples.len()] {
                assert_eq!(run(&samples, chunk_len), reference, "{set}: chunk length {chunk_len}");
            }
        }
    }

    #[test]
    fn silence_gives_no_lines_and_a_quality_of_zero() {
        let rows = Rc::new(RefCell::new(Vec::new()));
        let mut pipeline =
            Pipeline::with_defaults(LineAssembler::new(vec![Box::new(Recorder::new(&rows))]));
        pipeline.push(&vec![0.0; 48_000 * 20]);
        assert_eq!(pipeline.quality(), 0);
        assert!(!pipeline.is_locked());
        pipeline.finish();
        assert_eq!(*rows.borrow(), vec!["close".to_string()]);
    }
}
