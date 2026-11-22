//! A resampler that converts audio from another sample rate to the
//! decoder's 48 kHz, for recordings and sound inputs that are not at 48 kHz.
//!
//! # Method
//!
//! The two rates are written as a ratio of whole numbers: 44100 Hz to
//! 48000 Hz is exactly 160 to 147, with no drift however long the audio
//! runs. The signal is conceptually raised to `L` times the input rate,
//! low-pass filtered, and every `M`th sample kept, where `L / M` is the
//! ratio of output rate to input rate. Only the samples that are kept are
//! worked out (a polyphase filter), so the cost is a few dozen
//! multiplications per output sample.
//!
//! The filter is a Kaiser-windowed sinc that is flat up to 0.4 times the
//! lower of the two sample rates and at least 90 dB down from 0.6 times it.
//! A signal above 0.6 times the lower rate would fold back into the band
//! up to 0.4 times that rate when the rate is lowered, and the stop band
//! starts exactly there. For NAVTEX the only part that matters is the audio
//! around 1700 Hz, which any rate from 8000 Hz up leaves untouched (flat
//! to within 0.001 dB).
//!
//! # Alignment
//!
//! The filter is centred on each output sample, so output sample *k* is
//! the signal at time *k* / 48000 s, on the same time axis as the input,
//! with no delay. To do that it has to look a little way ahead, so a few
//! input samples are held back until more arrive, and [`Resampler::finish`]
//! gives the rest at the end. The signal is taken to be silent before the
//! start and after the end.
//!
//! The number of samples that come out is exactly the input length times
//! 48000 / rate, rounded up.
//!
//! All the arithmetic is in `f64`, in an order that does not depend on how
//! the audio is split into chunks, so the output is identical however it
//! is delivered.

use std::f64::consts::PI;

/// The rate the resampler produces, the decoder's own.
pub const OUTPUT_RATE: u32 = 48_000;

/// The lowest input rate accepted. The NAVTEX tones are around 1700 Hz,
/// so lower rates are of no use.
pub const MIN_RATE: u32 = 8_000;

/// The highest input rate accepted.
pub const MAX_RATE: u32 = 384_000;

/// The largest `L` in the ratio, the number of filter phases that are
/// stored. Every usual rate (8000, 11025, 12000, 16000, 22050, 24000,
/// 32000, 44100, 88200, 96000, 176400, 192000) needs 640 or fewer.
pub const MAX_PHASES: usize = 1_000;

/// How far down the stop band is, in dB, which sets the Kaiser window.
const STOP_BAND_DB: f64 = 90.0;

/// The input rates that need no resampling.
fn is_output_rate(rate: u32) -> bool {
    rate == OUTPUT_RATE
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// The ratio of output rate to input rate in lowest terms, as `(L, M)`.
fn ratio(rate: u32) -> (usize, usize) {
    let g = gcd(u64::from(rate), u64::from(OUTPUT_RATE));
    ((u64::from(OUTPUT_RATE) / g) as usize, (u64::from(rate) / g) as usize)
}

/// The part of the spectrum, as a fraction of the lower of the two rates,
/// that the conversion leaves untouched (flat to within 0.001 dB). Above
/// it the filter starts to roll off.
pub const FLAT_FRACTION: f64 = 0.4;

/// The highest audio frequency, in Hz, that audio coming in at `rate` Hz
/// keeps unchanged when it is converted to 48 kHz.
pub fn flat_limit_hz(rate: u32) -> f64 {
    FLAT_FRACTION * f64::from(rate.min(OUTPUT_RATE))
}

/// Checks that `rate` can be converted to 48 kHz, giving the reason if not.
pub fn check_rate(rate: u32) -> Result<(), String> {
    if !(MIN_RATE..=MAX_RATE).contains(&rate) {
        return Err(format!(
            "the sample rate {rate} Hz is not supported: rates from {MIN_RATE} to {MAX_RATE} Hz \
             can be converted to {OUTPUT_RATE} Hz"
        ));
    }
    let (up, _) = ratio(rate);
    if up > MAX_PHASES {
        return Err(format!(
            "the sample rate {rate} Hz cannot be converted to {OUTPUT_RATE} Hz: it is not a usual rate, and \
             the conversion would need {up} steps (the limit is {MAX_PHASES}). Usual rates such as 44100, \
             22050 or 96000 work"
        ));
    }
    Ok(())
}

/// The modified Bessel function of the first kind, order 0.
fn bessel_i0(x: f64) -> f64 {
    let quarter = x * x / 4.0;
    let mut term = 1.0;
    let mut sum = 1.0;
    let mut k = 1.0;
    while term > 1e-17 * sum {
        term *= quarter / (k * k);
        sum += term;
        k += 1.0;
    }
    sum
}

/// Converts audio from one sample rate to 48 kHz. See the module description.
pub struct Resampler {
    /// `Some` when the rate is already 48 kHz: the audio passes through.
    passthrough: bool,
    /// Output samples per `m` input samples, in lowest terms.
    up: usize,
    down: usize,
    /// Half the length of the filter, in input samples: the output sample
    /// at time *t* uses the input from *t* - `half` to *t* + `half`.
    half: usize,
    /// One row for each of the `up` phases, `2 * half + 1` taps wide, in the
    /// order of the input samples (oldest first), each row adding up to 1.
    taps: Vec<f64>,
    /// Input samples held, starting at absolute index `first`. The signal
    /// before the start is silence, so the buffer begins with zeros.
    buf: Vec<f32>,
    first: i64,
    /// Input samples received so far.
    received: u64,
    /// The index of the next output sample.
    next_out: u64,
}

impl Resampler {
    /// A resampler from `rate` Hz to 48 kHz, or the reason why that is not
    /// possible. At 48000 Hz it passes the audio through unchanged.
    pub fn new(rate: u32) -> Result<Self, String> {
        if is_output_rate(rate) {
            return Ok(Resampler {
                passthrough: true,
                up: 1,
                down: 1,
                half: 0,
                taps: Vec::new(),
                buf: Vec::new(),
                first: 0,
                received: 0,
                next_out: 0,
            });
        }
        check_rate(rate)?;
        let (up, down) = ratio(rate);
        let lower = f64::from(rate.min(OUTPUT_RATE));
        let working_rate = up as f64 * f64::from(rate);

        // The Kaiser design rules: the length needed for the stop band depth
        // and the width of the transition (0.4 to 0.6 times the lower rate).
        let beta = 0.1102 * (STOP_BAND_DB - 8.7);
        let transition = 2.0 * PI * 0.2 * lower / working_rate;
        let length = (STOP_BAND_DB - 7.95) / (2.285 * transition);
        let half = ((length / (2.0 * up as f64)).ceil() as usize).max(2);
        let width = 2 * half + 1;
        let total = 2 * up * half + 1;
        let centre = (up * half) as f64;
        let cutoff = 0.5 * lower;

        let norm = bessel_i0(beta);
        let prototype: Vec<f64> = (0..total)
            .map(|j| {
                let t = j as f64 - centre;
                let ideal = if t == 0.0 { 2.0 * cutoff / working_rate } else { (2.0 * PI * cutoff * t / working_rate).sin() / (PI * t) };
                let r = t / centre;
                ideal * bessel_i0(beta * (1.0 - r * r).max(0.0).sqrt()) / norm
            })
            .collect();

        // Split into phases, newest sample's tap first, then turn each row
        // round so it lines up with the samples oldest first.
        let mut taps = vec![0.0; up * width];
        for phase in 0..up {
            let row = &mut taps[phase * width..(phase + 1) * width];
            for (j, slot) in row.iter_mut().rev().enumerate() {
                *slot = prototype.get(phase + j * up).copied().unwrap_or(0.0);
            }
            let sum: f64 = row.iter().sum();
            for tap in row.iter_mut() {
                *tap /= sum;
            }
        }

        Ok(Resampler {
            passthrough: false,
            up,
            down,
            half,
            taps,
            buf: vec![0.0; 2 * half],
            first: -(2 * half as i64),
            received: 0,
            next_out: 0,
        })
    }

    /// True if the audio passes through unchanged.
    pub fn is_passthrough(&self) -> bool {
        self.passthrough
    }

    /// Converts the next piece of audio (any length). The result is not
    /// always the same length as the input, and a few of the last samples
    /// that were given stay inside until more arrive or [`finish`](Self::finish)
    /// is called.
    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if self.passthrough {
            return input.to_vec();
        }
        self.buf.extend_from_slice(input);
        self.received += input.len() as u64;
        let mut out = Vec::with_capacity(input.len() * self.up / self.down + 1);
        self.produce(&mut out, None);
        out
    }

    /// Call once at the end of the audio: returns the samples still
    /// inside, so that the total is exactly the input length times
    /// 48000 / rate, rounded up. The resampler should not be used again
    /// afterwards.
    pub fn finish(&mut self) -> Vec<f32> {
        if self.passthrough {
            return Vec::new();
        }
        let (up, down) = (self.up as u64, self.down as u64);
        let total = (self.received * up).div_ceil(down);
        // Silence after the end, enough for the last samples to be worked out.
        self.buf.resize(self.buf.len() + self.half + 2, 0.0);
        let mut out = Vec::new();
        self.produce(&mut out, Some(total));
        out
    }

    /// Works out every output sample that the input held so far allows (and
    /// that is before `limit`, if there is one).
    fn produce(&mut self, out: &mut Vec<f32>, limit: Option<u64>) {
        let width = 2 * self.half + 1;
        let end = self.first + self.buf.len() as i64;
        loop {
            let k = self.next_out;
            if limit.is_some_and(|limit| k >= limit) {
                break;
            }
            let position = k * self.down as u64;
            // The newest input sample the output sample needs.
            let newest = (position / self.up as u64) as i64 + self.half as i64;
            if newest >= end {
                break;
            }
            let phase = (position % self.up as u64) as usize;
            let row = &self.taps[phase * width..(phase + 1) * width];
            let start = (newest - 2 * self.half as i64 - self.first) as usize;
            let sum: f64 = row.iter().zip(&self.buf[start..start + width]).map(|(t, x)| t * f64::from(*x)).sum();
            out.push(sum as f32);
            self.next_out += 1;
        }
        self.forget_old();
    }

    /// Drops the input that no later output sample needs, now and then.
    fn forget_old(&mut self) {
        let oldest_needed = (self.next_out * self.down as u64 / self.up as u64) as i64 - self.half as i64;
        let surplus = oldest_needed - self.first;
        if surplus > 16_384 {
            self.buf.drain(..surplus as usize);
            self.first = oldest_needed;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const USUAL_RATES: [u32; 13] =
        [8_000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 88_200, 96_000, 176_400, 192_000, 48_000];

    /// A sine of `freq` Hz and amplitude 0.5 sampled at `rate`, `n` samples.
    fn sine(freq: f64, rate: u32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (0.5 * (2.0 * PI * freq * i as f64 / f64::from(rate)).sin()) as f32).collect()
    }

    /// Resamples all of `input` with a new resampler.
    fn convert(rate: u32, input: &[f32]) -> Vec<f32> {
        let mut resampler = Resampler::new(rate).unwrap();
        let mut out = resampler.process(input);
        out.extend(resampler.finish());
        out
    }

    /// The largest difference from the exact sine at the output times, in
    /// the middle of a quarter-second tone (the ends are left out).
    fn tone_error(rate: u32, freq: f64) -> f64 {
        let n = (rate / 4) as usize;
        let out = convert(rate, &sine(freq, rate, n));
        let ideal = sine(freq, OUTPUT_RATE, out.len());
        (500..out.len() - 500).map(|k| f64::from(out[k] - ideal[k]).abs()).fold(0.0, f64::max)
    }

    #[test]
    fn the_ratios_of_the_usual_rates_are_exact() {
        for (rate, up, down) in [
            (44_100, 160, 147),
            (22_050, 320, 147),
            (11_025, 640, 147),
            (8_000, 6, 1),
            (12_000, 4, 1),
            (16_000, 3, 1),
            (24_000, 2, 1),
            (32_000, 3, 2),
            (96_000, 1, 2),
            (88_200, 80, 147),
            (176_400, 40, 147),
            (192_000, 1, 4),
            (47_952, 1_000, 999),
        ] {
            assert_eq!(ratio(rate), (up, down), "{rate} Hz");
            assert!(check_rate(rate).is_ok(), "{rate} Hz");
        }
    }

    #[test]
    fn the_flat_limit_is_four_tenths_of_the_lower_rate() {
        assert_eq!(flat_limit_hz(8_000), 3_200.0);
        assert_eq!(flat_limit_hz(44_100), 17_640.0);
        assert_eq!(flat_limit_hz(48_000), 19_200.0);
        assert_eq!(flat_limit_hz(96_000), 19_200.0);
    }

    #[test]
    fn rates_that_cannot_be_used_are_refused_with_the_reason() {
        for rate in [0, 4_000, 7_999, 384_001, 1_000_000] {
            let message = check_rate(rate).unwrap_err();
            assert!(message.contains(&rate.to_string()) && message.contains("8000") && message.contains("384000"), "{message}");
            assert!(Resampler::new(rate).is_err(), "{rate}");
        }
        // Inside the range, but the ratio to 48000 is too awkward.
        for rate in [44_101, 44_117, 44_056] {
            let message = check_rate(rate).unwrap_err();
            assert!(message.contains(&rate.to_string()) && message.contains("not a usual rate") && message.contains("1000"), "{message}");
        }
    }

    #[test]
    fn the_output_has_exactly_the_length_the_ratio_gives() {
        for rate in USUAL_RATES {
            for n in [0usize, 1, 2, 5, 146, 147, 148, 1_000, 4_410, 44_100, 44_101, 100_003] {
                let out = convert(rate, &vec![0.25; n]);
                let want = (n as u64 * u64::from(OUTPUT_RATE)).div_ceil(u64::from(rate)) as usize;
                assert_eq!(out.len(), want, "{n} samples at {rate} Hz");
            }
        }
    }

    #[test]
    fn a_tone_comes_out_at_the_same_pitch_and_in_step_with_the_one_that_went_in() {
        // The exact sine at the output times is the reference, so the error
        // covers gain, phase (the time alignment), the images and the aliases at once.
        for rate in USUAL_RATES {
            let lower = f64::from(rate.min(OUTPUT_RATE));
            for freq in [100.0, 1_000.0, 1_615.0, 1_700.0, 1_785.0, 2_500.0, 0.2 * lower, 0.39 * lower] {
                if freq >= 0.4 * lower {
                    continue;
                }
                let error = tone_error(rate, freq);
                assert!(error < 2.0e-4, "{freq} Hz at {rate} Hz: largest error {error:.2e}");
            }
        }
    }

    #[test]
    fn the_navtex_tones_are_changed_by_next_to_nothing() {
        for rate in USUAL_RATES {
            for freq in [1_615.0, 1_700.0, 1_785.0] {
                let n = (rate / 2) as usize;
                let out = convert(rate, &sine(freq, rate, n));
                let ideal = sine(freq, OUTPUT_RATE, out.len());
                let rms = |s: &[f32]| (s.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / s.len() as f64).sqrt();
                let gain_db = 20.0 * (rms(&out[2_000..out.len() - 2_000]) / rms(&ideal[2_000..out.len() - 2_000])).log10();
                assert!(gain_db.abs() < 0.001, "{freq} Hz at {rate} Hz: {gain_db:.5} dB");
            }
        }
    }

    #[test]
    fn a_tone_that_would_fold_back_is_removed() {
        // Lowering the rate: a tone between 0.6 times the lower rate and the
        // old Nyquist rate would alias into the wanted band. It must be gone.
        for rate in [96_000u32, 88_200, 176_400, 192_000, 44_100, 32_000] {
            let lower = f64::from(rate.min(OUTPUT_RATE));
            for freq in [0.62 * lower, 0.75 * lower, 0.9 * lower, f64::from(rate) / 2.0 - 100.0] {
                if freq >= f64::from(rate) / 2.0 || freq < 0.6 * lower {
                    continue;
                }
                let n = (rate / 4) as usize;
                let out = convert(rate, &sine(freq, rate, n));
                let worst = out[1_000..out.len() - 1_000].iter().map(|v| f64::from(*v).abs()).fold(0.0, f64::max);
                // 0.5 in, so 90 dB down is 1.6e-5.
                assert!(worst < 5.0e-5, "{freq:.0} Hz at {rate} Hz leaves {worst:.2e}");
            }
        }
    }

    #[test]
    fn a_steady_level_stays_steady() {
        for rate in USUAL_RATES {
            let out = convert(rate, &vec![0.5; (rate / 2) as usize]);
            let worst = out[2_000..out.len() - 2_000].iter().map(|v| (f64::from(*v) - 0.5).abs()).fold(0.0, f64::max);
            assert!(worst < 1.0e-4, "{rate} Hz: {worst:.2e}");
        }
    }

    #[test]
    fn the_output_does_not_depend_on_how_the_audio_is_split_into_chunks() {
        let rate = 44_100;
        let n = 20_000;
        let mut state = 99u32;
        let input: Vec<f32> = (0..n)
            .map(|i| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                0.3 * ((state >> 8) as f32 / (1u32 << 24) as f32 - 0.5) + 0.2 * (2.0 * PI * 1700.0 * i as f64 / 44_100.0).sin() as f32
            })
            .collect();
        let whole = convert(rate, &input);
        for sizes in [vec![1usize], vec![7], vec![147], vec![100, 1, 4095], vec![441, 441, 442], vec![30_000]] {
            let mut resampler = Resampler::new(rate).unwrap();
            let mut out = Vec::new();
            let (mut at, mut k) = (0, 0);
            while at < n {
                let size = sizes[k % sizes.len()].min(n - at);
                out.extend(resampler.process(&input[at..at + size]));
                at += size;
                k += 1;
            }
            out.extend(resampler.finish());
            assert_eq!(out, whole, "chunk sizes {sizes:?}");
        }
    }

    #[test]
    fn a_long_run_is_as_good_as_a_short_one() {
        // Two minutes at 44.1 kHz in chunks of 0.1 s: the held-back input is
        // trimmed again and again, and the time axis must not slip.
        let rate = 44_100;
        let n = rate as usize * 120;
        let mut resampler = Resampler::new(rate).unwrap();
        let mut emitted = 0usize;
        let mut worst = 0.0f64;
        let mut at = 0;
        while at < n {
            let size = 4_410.min(n - at);
            let chunk: Vec<f32> =
                (at..at + size).map(|i| (0.5 * (2.0 * PI * 1700.0 * i as f64 / 44_100.0).sin()) as f32).collect();
            let out = resampler.process(&chunk);
            if at > 44_100 {
                for (j, y) in out.iter().enumerate() {
                    let k = (emitted + j) as f64;
                    let want = 0.5 * (2.0 * PI * 1700.0 * k / 48_000.0).sin();
                    worst = worst.max((f64::from(*y) - want).abs());
                }
            }
            emitted += out.len();
            at += size;
        }
        emitted += resampler.finish().len();
        assert_eq!(emitted, n * 160 / 147);
        assert!(worst < 2.0e-4, "the largest error after two minutes is {worst:.2e}");
    }

    #[test]
    fn nothing_is_lost_at_the_end() {
        // A burst right at the end must come out whole.
        for rate in [44_100u32, 8_000, 96_000] {
            let n = rate as usize / 2;
            let burst = (rate / 10) as usize;
            let mut input = vec![0.0f32; n];
            input[n - burst..].copy_from_slice(&sine(1_700.0, rate, burst)[..]);
            let out = convert(rate, &input);
            let energy = |s: &[f32]| s.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>();
            let in_energy = energy(&input) * f64::from(OUTPUT_RATE) / f64::from(rate);
            let ratio = energy(&out) / in_energy;
            assert!((ratio - 1.0).abs() < 0.01, "{rate} Hz: {ratio:.4} of the energy came out");
            // Without `finish` the last few input samples would still be held back.
            let mut resampler = Resampler::new(rate).unwrap();
            let before_finish = resampler.process(&input).len();
            assert!(before_finish < out.len());
        }
    }

    #[test]
    fn silence_in_gives_silence_out() {
        assert!(convert(44_100, &vec![0.0; 10_000]).iter().all(|v| *v == 0.0));
    }

    #[test]
    fn audio_already_at_48000_passes_through_unchanged() {
        let input: Vec<f32> = (0..1_000).map(|i| (i as f32 * 0.37).sin()).collect();
        let mut resampler = Resampler::new(48_000).unwrap();
        assert!(resampler.is_passthrough());
        assert_eq!(resampler.process(&input), input);
        assert!(resampler.finish().is_empty());
        assert!(!Resampler::new(44_100).unwrap().is_passthrough());
    }

    #[test]
    fn the_filter_rows_each_add_up_to_one() {
        // Every phase keeps the level of a steady signal.
        for rate in [44_100, 8_000, 96_000] {
            let r = Resampler::new(rate).unwrap();
            let width = 2 * r.half + 1;
            for row in r.taps.chunks(width) {
                assert!((row.iter().sum::<f64>() - 1.0).abs() < 1e-12);
            }
            assert_eq!(r.taps.len(), r.up * width);
        }
    }

    #[test]
    fn a_very_short_input_does_not_panic() {
        for rate in USUAL_RATES {
            for n in 0..5 {
                let out = convert(rate, &vec![0.5; n]);
                assert_eq!(out.len(), (n as u64 * 48_000).div_ceil(u64::from(rate)) as usize);
            }
        }
    }
}
