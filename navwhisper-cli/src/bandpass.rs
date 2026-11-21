//! An optional 400 Hz band-pass filter for the audio, placed in front of the
//! decoder for receivers that do not already filter narrowly.
//!
//! The pass band is centred on `centre_freq` (so 1500 to 1900 Hz for the
//! default 1700 Hz) and is 400 Hz wide, measured at the -3 dB points. It
//! has the same shape as the 257-tap Blackman filter in SDR Console that the
//! decoder was tuned with: flat to better than 0.1 dB within 150 Hz of the
//! centre, 3 dB down at 200 Hz, 60 dB down by 294 Hz and about 75 dB down
//! beyond 300 Hz.
//!
//! # How it works
//!
//! A filter this sharp, built directly at 48 kHz, would need about 1500
//! taps. Instead the wanted band is shifted down to 0 Hz, where it is only
//! 400 Hz wide and the sample rate can be lowered a lot, filtered there, and
//! shifted back:
//!
//! ```text
//!  x --> mix down by centre --> decimate 6 --> decimate 4 --> interpolate 24 --> mix up --> y
//!           (complex)         (48 to 8 kHz)   (8 to 2 kHz)    (2 to 48 kHz)
//!                              49 taps         257 taps        193 taps
//!                              (loose)         (the sharp one) (loose)
//! ```
//!
//! The 257-tap stage, a Blackman-windowed low-pass at 8 kHz, gives the
//! response described above. The other two only have to remove the aliases
//! and images of the sample-rate changes, so they are short. The whole chain
//! costs a few million multiplications a second, a fraction of one per cent
//! of a core.
//!
//! Because the filter's shape is fixed and only the mixing frequency depends
//! on `centre_freq`, the response is the same wherever the centre is.
//!
//! # Delay
//!
//! The filter delays the audio by [`latency_samples`] samples (about 18 ms).
//! That delay is removed again here: sample *n* of the output is the filtered
//! version of sample *n* of the input, and [`Bandpass::finish`] returns the
//! tail still inside the filter, so that exactly as many samples come out as
//! went in.
//!
//! All the arithmetic is done in `f64`, in an order that does not depend on
//! how the audio is split into chunks, so the output is identical however
//! it is delivered.

use std::f64::consts::PI;

/// The only sample rate the program supports.
pub const SAMPLE_RATE: f64 = 48_000.0;

/// Width of the pass band, between the -3 dB points.
pub const BANDWIDTH_HZ: f64 = 400.0;

/// Lowest centre frequency accepted. Below this the mirror image of the
/// wanted band (the negative frequencies of a real signal) would reach into
/// the pass band.
pub const MIN_CENTRE_HZ: f64 = 300.0;

/// Highest centre frequency accepted. Above this the band would run up
/// against half the sample rate (24 kHz) and its own mirror image.
pub const MAX_CENTRE_HZ: f64 = 23_000.0;

/// 48 kHz to 8 kHz.
const DECIMATE_1: usize = 6;
/// 8 kHz to 2 kHz.
const DECIMATE_2: usize = 4;
/// 2 kHz back to 48 kHz.
const INTERPOLATE: usize = DECIMATE_1 * DECIMATE_2;

/// Taps and cut-off of the three filters. All the lengths are odd, so each
/// filter's delay is a whole number of samples.
const TAPS_1: usize = 49;
const CUTOFF_1_HZ: f64 = 3_800.0;
const TAPS_2: usize = 257;
/// Chosen so the whole filter is 3.01 dB down at 200 Hz from the centre.
const CUTOFF_2_HZ: f64 = 216.1;
const TAPS_3: usize = 193;
const CUTOFF_3_HZ: f64 = 1_000.0;

/// How many samples later than its input an output sample would come, if
/// the delay were not removed. Worked out from the three filters' delays
/// and where in each block of input the decimators take their outputs.
const LATENCY: usize =
    (TAPS_3 - 1) / 2 + DECIMATE_1 * ((TAPS_2 - 1) / 2) + (TAPS_1 - 1) / 2 + 1 - INTERPOLATE;

/// The delay of the filter, in samples at 48 kHz, that is removed again
/// internally. It is also how long the tail is that
/// [`Bandpass::finish`] has to flush.
pub const fn latency_samples() -> usize {
    LATENCY
}

/// Checks that a centre frequency can be used, giving the reason if not.
pub fn check_centre(centre_hz: f64) -> Result<(), String> {
    if centre_hz.is_finite() && (MIN_CENTRE_HZ..=MAX_CENTRE_HZ).contains(&centre_hz) {
        Ok(())
    } else {
        Err(format!(
            "the {BANDWIDTH_HZ} Hz band-pass filter needs centre_freq to be between \
             {MIN_CENTRE_HZ} and {MAX_CENTRE_HZ} Hz, got {centre_hz}"
        ))
    }
}

/// A Blackman-windowed low-pass filter with an odd number of taps, scaled so
/// that the taps add up to `gain`.
fn low_pass(taps: usize, cutoff_hz: f64, rate_hz: f64, gain: f64) -> Vec<f64> {
    debug_assert!(taps & 1 == 1);
    let middle = (taps - 1) as f64 / 2.0;
    let fc = cutoff_hz / rate_hz;
    let mut h: Vec<f64> = (0..taps)
        .map(|k| {
            let x = k as f64 - middle;
            let sinc = if x == 0.0 { 2.0 * fc } else { (2.0 * PI * fc * x).sin() / (PI * x) };
            let phase = 2.0 * PI * k as f64 / (taps - 1) as f64;
            let window = 0.42 - 0.5 * phase.cos() + 0.08 * (2.0 * phase).cos();
            sinc * window
        })
        .collect();
    let sum: f64 = h.iter().sum();
    for tap in &mut h {
        *tap *= gain / sum;
    }
    h
}

/// A complex number that turns by a fixed angle with every step: a cheap
/// sine/cosine generator.
struct Rotor {
    re: f64,
    im: f64,
    step_re: f64,
    step_im: f64,
    steps: u32,
}

impl Rotor {
    /// Starts at the angle `start` (radians) and turns by `step` radians
    /// each time.
    fn new(start: f64, step: f64) -> Self {
        Rotor { re: start.cos(), im: start.sin(), step_re: step.cos(), step_im: step.sin(), steps: 0 }
    }

    /// The current value (cosine, sine), then turns one step.
    fn advance(&mut self) -> (f64, f64) {
        let now = (self.re, self.im);
        let re = self.re * self.step_re - self.im * self.step_im;
        let im = self.re * self.step_im + self.im * self.step_re;
        self.re = re;
        self.im = im;
        // Rounding errors slowly change the length; put it right now and then.
        self.steps += 1;
        if self.steps == 1024 {
            self.steps = 0;
            let scale = 1.0 / (self.re * self.re + self.im * self.im).sqrt();
            self.re *= scale;
            self.im *= scale;
        }
        now
    }
}

/// A low-pass filter on complex samples that also keeps only every
/// `factor`th output.
struct Decimator {
    taps: Vec<f64>,
    factor: usize,
    re: Vec<f64>,
    im: Vec<f64>,
    since_output: usize,
}

impl Decimator {
    fn new(taps: Vec<f64>, factor: usize) -> Self {
        let history = vec![0.0; taps.len() - 1];
        Decimator { taps, factor, re: history.clone(), im: history, since_output: 0 }
    }

    /// Takes in one sample; gives back a filtered one after every
    /// `factor`th.
    fn push(&mut self, re: f64, im: f64) -> Option<(f64, f64)> {
        self.re.push(re);
        self.im.push(im);
        self.since_output += 1;
        if self.since_output < self.factor {
            self.forget_old();
            return None;
        }
        self.since_output = 0;
        let n = self.taps.len();
        let start = self.re.len() - n;
        // The taps are symmetrical, so it does not matter which way round
        // they are laid against the samples.
        let mut sum_re = 0.0;
        let mut sum_im = 0.0;
        for ((tap, r), i) in self.taps.iter().zip(&self.re[start..]).zip(&self.im[start..]) {
            sum_re += tap * r;
            sum_im += tap * i;
        }
        self.forget_old();
        Some((sum_re, sum_im))
    }

    /// Drops the samples that no output will need again, now and then.
    fn forget_old(&mut self) {
        let keep = self.taps.len() - 1;
        if self.re.len() > 16 * self.taps.len() {
            let cut = self.re.len() - keep;
            self.re.drain(..cut);
            self.im.drain(..cut);
        }
    }
}

/// Raises the sample rate of complex samples by `factor`, filtering out the
/// images that creates.
struct Interpolator {
    /// Scaled by `factor`, to make up for the zeros put in between.
    taps: Vec<f64>,
    factor: usize,
    /// The latest input samples, newest first.
    re: Vec<f64>,
    im: Vec<f64>,
}

impl Interpolator {
    fn new(taps: Vec<f64>, factor: usize) -> Self {
        let held = taps.len().div_ceil(factor);
        Interpolator { taps, factor, re: vec![0.0; held], im: vec![0.0; held] }
    }

    /// Takes in one sample and gives back `factor` samples.
    fn push(&mut self, re: f64, im: f64, out: &mut [(f64, f64)]) {
        self.re.rotate_right(1);
        self.im.rotate_right(1);
        self.re[0] = re;
        self.im[0] = im;
        for (phase, slot) in out.iter_mut().enumerate() {
            let mut sum_re = 0.0;
            let mut sum_im = 0.0;
            let mut k = phase;
            let mut back = 0;
            while k < self.taps.len() {
                sum_re += self.taps[k] * self.re[back];
                sum_im += self.taps[k] * self.im[back];
                k += self.factor;
                back += 1;
            }
            *slot = (sum_re, sum_im);
        }
    }
}

/// The band-pass filter. See the module description.
pub struct Bandpass {
    centre_hz: f64,
    /// Generates cos and sin of the mixing angle, turning the wrong way, so
    /// that a signal at the centre frequency comes down to 0 Hz.
    down: Rotor,
    /// The same, turning the other way, for mixing back up.
    up: Rotor,
    first: Decimator,
    second: Decimator,
    third: Interpolator,
    /// Samples of input received (not counting those flushed in by `finish`).
    received: u64,
    /// Samples from the end of the interpolator so far, including the
    /// first `LATENCY`, which are thrown away.
    produced: u64,
    /// Samples of output given back.
    emitted: u64,
}

impl Bandpass {
    /// A filter for a band centred on `centre_hz`, or the reason why that
    /// is not possible.
    pub fn new(centre_hz: f64) -> Result<Self, String> {
        check_centre(centre_hz)?;
        let omega = 2.0 * PI * centre_hz / SAMPLE_RATE;
        Ok(Bandpass {
            centre_hz,
            down: Rotor::new(0.0, -omega),
            // Output sample m stands for input sample m - LATENCY, so the
            // oscillator that mixes back up starts that many steps early.
            up: Rotor::new(-omega * LATENCY as f64, omega),
            first: Decimator::new(low_pass(TAPS_1, CUTOFF_1_HZ, SAMPLE_RATE, 1.0), DECIMATE_1),
            second: Decimator::new(
                low_pass(TAPS_2, CUTOFF_2_HZ, SAMPLE_RATE / DECIMATE_1 as f64, 1.0),
                DECIMATE_2,
            ),
            third: Interpolator::new(
                low_pass(TAPS_3, CUTOFF_3_HZ, SAMPLE_RATE, INTERPOLATE as f64),
                INTERPOLATE,
            ),
            received: 0,
            produced: 0,
            emitted: 0,
        })
    }

    /// The centre frequency the filter was made for.
    pub fn centre_hz(&self) -> f64 {
        self.centre_hz
    }

    /// Filters the next piece of audio (any length). The result is not
    /// always the same length as the input: the first
    /// [`latency_samples`] samples of a recording produce no output yet,
    /// and [`finish`](Bandpass::finish) gives them back at the end.
    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        let mut out = Vec::with_capacity(input.len());
        for &x in input {
            self.received += 1;
            self.push_sample(f64::from(x), &mut out);
        }
        out
    }

    /// Call once at the end of the audio: returns the samples that are still
    /// inside the filter, so that in total exactly as many samples have come
    /// out as went in. The filter should not be used again afterwards.
    pub fn finish(&mut self) -> Vec<f32> {
        let mut out = Vec::new();
        while self.emitted < self.received {
            for _ in 0..INTERPOLATE {
                self.push_sample(0.0, &mut out);
            }
        }
        // The last block of zeros may have gone a little past the end.
        let extra = (self.emitted - self.received) as usize;
        out.truncate(out.len() - extra);
        self.emitted = self.received;
        out
    }

    fn push_sample(&mut self, x: f64, out: &mut Vec<f32>) {
        let (cos, sin) = self.down.advance();
        let Some((a, b)) = self.first.push(x * cos, x * sin) else { return };
        let Some((c, d)) = self.second.push(a, b) else { return };
        let mut block = [(0.0, 0.0); INTERPOLATE];
        self.third.push(c, d, &mut block);
        for (re, im) in block {
            let (cos, sin) = self.up.advance();
            if self.produced >= LATENCY as u64 {
                out.push((2.0 * (re * cos - im * sin)) as f32);
                self.emitted += 1;
            }
            self.produced += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sine of the given frequency (Hz) and amplitude, `n` samples long.
    fn sine(freq: f64, amplitude: f64, n: usize) -> Vec<f32> {
        (0..n).map(|i| (amplitude * (2.0 * PI * freq * i as f64 / SAMPLE_RATE).sin()) as f32).collect()
    }

    /// Runs a whole signal through a new filter and returns all the output.
    fn run(centre: f64, input: &[f32]) -> Vec<f32> {
        let mut filter = Bandpass::new(centre).unwrap();
        let mut out = filter.process(input);
        out.extend(filter.finish());
        out
    }

    /// How much a steady sine at `freq` is amplified or reduced, in dB, by a
    /// filter centred on `centre`. The ends are left out of the
    /// measurement so the start-up and finishing effects do not count.
    fn gain_db(centre: f64, freq: f64) -> f64 {
        let n = 24_000;
        let input = sine(freq, 0.5, n);
        let out = run(centre, &input);
        let skip = 6_000;
        let rms = |s: &[f32]| (s.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / s.len() as f64).sqrt();
        20.0 * (rms(&out[skip..n - skip]) / rms(&input[skip..n - skip])).log10()
    }

    /// The response of the sharp stage alone at `offset` Hz from the centre
    /// (it is a low-pass at 8 kHz), worked out from its taps.
    fn stage_2_db(offset: f64) -> f64 {
        let taps = low_pass(TAPS_2, CUTOFF_2_HZ, SAMPLE_RATE / DECIMATE_1 as f64, 1.0);
        let w = 2.0 * PI * offset / (SAMPLE_RATE / DECIMATE_1 as f64);
        let re: f64 = taps.iter().enumerate().map(|(k, t)| t * (w * k as f64).cos()).sum();
        let im: f64 = taps.iter().enumerate().map(|(k, t)| t * (w * k as f64).sin()).sum();
        20.0 * re.hypot(im).log10()
    }

    #[test]
    fn the_delay_is_what_the_three_filters_and_the_decimation_give() {
        // 24 + 6 * 128 + 96 + 1 - 24, worked out by hand in the module notes.
        assert_eq!(latency_samples(), 865);
        // About 18 ms.
        assert!((latency_samples() as f64 / SAMPLE_RATE - 0.018).abs() < 0.001);
    }

    #[test]
    fn the_pass_band_is_flat_and_3_db_down_at_200_hz_from_the_centre() {
        for (offset, low, high) in [
            (0.0, -0.05, 0.05),
            (50.0, -0.05, 0.05),
            (100.0, -0.05, 0.05),
            (150.0, -0.15, 0.02),
            (185.0, -1.6, -1.1),
            (200.0, -3.2, -2.8),
        ] {
            for sign in [1.0, -1.0] {
                let db = gain_db(1700.0, 1700.0 + sign * offset);
                assert!((low..=high).contains(&db), "{offset} Hz {} the centre: {db:.3} dB", if sign > 0.0 { "above" } else { "below" });
            }
        }
    }

    #[test]
    fn the_response_falls_away_steeply_outside_the_pass_band() {
        // The reference values are from the design: -18 dB at 250 Hz, -60 dB
        // at 294 Hz, and better than -70 dB from 300 Hz on.
        for sign in [1.0, -1.0] {
            let at_250 = gain_db(1700.0, 1700.0 + sign * 250.0);
            assert!((-19.5..=-17.0).contains(&at_250), "250 Hz: {at_250:.2} dB");
            let at_295 = gain_db(1700.0, 1700.0 + sign * 295.0);
            assert!(at_295 < -58.0, "295 Hz: {at_295:.2} dB");
            for offset in [310.0, 400.0, 600.0, 1000.0, 3000.0, 8000.0, 15000.0, 20000.0] {
                let f = 1700.0 + sign * offset;
                if f > 100.0 && f < 23_900.0 {
                    let db = gain_db(1700.0, f);
                    assert!(db < -70.0, "{offset} Hz from the centre: {db:.2} dB");
                }
            }
        }
    }

    #[test]
    fn the_measured_response_follows_the_sharp_stage_in_the_pass_band_and_skirts() {
        // The two loose filters should add next to nothing to what the sharp
        // one does, anywhere that matters.
        for offset in [0.0, 100.0, 180.0, 200.0, 220.0, 250.0, 275.0] {
            let measured = gain_db(2100.0, 2100.0 + offset);
            let expected = stage_2_db(offset);
            assert!((measured - expected).abs() < 0.05, "{offset} Hz: measured {measured:.3}, sharp stage {expected:.3}");
        }
    }

    #[test]
    fn the_response_is_the_same_whatever_the_centre() {
        for centre in [MIN_CENTRE_HZ, 700.0, 1700.0, 3700.0, 9000.0, 16_000.0, 22_000.0, MAX_CENTRE_HZ] {
            let middle = gain_db(centre, centre);
            let edge = gain_db(centre, centre + 200.0);
            let beside = gain_db(centre, centre + 400.0);
            assert!(middle.abs() < 0.05, "centre {centre}: {middle:.3} dB at the centre");
            assert!((edge + 3.01).abs() < 0.2, "centre {centre}: {edge:.3} dB at +200 Hz");
            assert!(beside < -70.0, "centre {centre}: {beside:.2} dB at +400 Hz");
        }
    }

    #[test]
    fn a_tone_at_the_centre_comes_out_in_step_with_the_one_that_went_in() {
        // If the delay were not taken out, a 1 sample error would be a
        // phase error of 0.22 rad at 1700 Hz, an error of 20 per cent.
        let n = 12_000;
        let input = sine(1700.0, 0.5, n);
        let out = run(1700.0, &input);
        assert_eq!(out.len(), n);
        let worst = (3_000..n - 3_000).map(|i| (out[i] - input[i]).abs()).fold(0.0f32, f32::max);
        assert!(worst < 0.002, "largest difference {worst}");
    }

    #[test]
    fn a_tone_off_centre_stays_in_step_too() {
        // Linear phase: every frequency in the pass band is delayed by the
        // same amount, and that delay has been removed.
        let n = 12_000;
        let input = sine(1790.0, 0.5, n);
        let out = run(1700.0, &input);
        let gain = 10f64.powf(gain_db(1700.0, 1790.0) / 20.0) as f32;
        let worst = (3_000..n - 3_000).map(|i| (out[i] - gain * input[i]).abs()).fold(0.0f32, f32::max);
        assert!(worst < 0.002, "largest difference {worst}");
    }

    #[test]
    fn as_many_samples_come_out_as_went_in() {
        for n in [0, 1, 5, 23, 24, 25, 864, 865, 866, 1000, 5000, 12_345] {
            let input = sine(1700.0, 0.3, n);
            assert_eq!(run(1700.0, &input).len(), n, "{n} samples in");
        }
    }

    #[test]
    fn nothing_is_lost_at_the_end_of_a_recording() {
        // A short burst right at the end must still come out in full.
        let n = 6_000;
        let mut input = vec![0.0f32; n];
        let burst = sine(1700.0, 0.5, 2_000);
        input[n - 2_000..].copy_from_slice(&burst);
        let out = run(1700.0, &input);
        let energy = |s: &[f32]| s.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>();
        let ratio = energy(&out[n - 1_500..]) / energy(&input[n - 1_500..]);
        assert!(ratio > 0.97 && ratio < 1.03, "the last 1500 samples keep {ratio:.3} of their energy");
        // Without `finish` the last stretch would still be inside the filter.
        let mut filter = Bandpass::new(1700.0).unwrap();
        let without = filter.process(&input).len();
        assert!(without + latency_samples() <= n && without + latency_samples() + INTERPOLATE > n, "{without} of {n} samples");
    }

    #[test]
    fn the_output_does_not_depend_on_how_the_audio_is_split_into_chunks() {
        // Some noise-like input with a tone in it.
        let n = 30_000;
        let mut state = 12345u32;
        let input: Vec<f32> = (0..n)
            .map(|i| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (state >> 8) as f32 / (1u32 << 24) as f32 - 0.5;
                0.3 * noise + 0.2 * (2.0 * PI * 1700.0 * i as f64 / SAMPLE_RATE).sin() as f32
            })
            .collect();
        let whole = run(1700.0, &input);
        for sizes in [vec![1usize], vec![7], vec![24], vec![100, 1, 4095], vec![480, 480, 481], vec![1000, 3, 17, 5000]] {
            let mut filter = Bandpass::new(1700.0).unwrap();
            let mut out = Vec::new();
            let mut at = 0;
            let mut k = 0;
            while at < n {
                let size = sizes[k % sizes.len()].min(n - at);
                out.extend(filter.process(&input[at..at + size]));
                at += size;
                k += 1;
            }
            out.extend(filter.finish());
            assert_eq!(out, whole, "chunk sizes {sizes:?}");
        }
    }

    #[test]
    fn silence_in_gives_silence_out() {
        let out = run(1700.0, &vec![0.0; 5_000]);
        assert!(out.iter().all(|v| *v == 0.0));
    }

    #[test]
    fn a_steady_signal_does_not_drift_over_a_long_run() {
        // Thirty seconds of a tone at the centre, in chunks of 0.1 s: the
        // oscillators must keep their phase and size. (Every 1024th step
        // they are put right, so this passes that point thousands of times.)
        let n = 48_000 * 30;
        let mut filter = Bandpass::new(1700.0).unwrap();
        let mut worst = 0.0f64;
        let mut emitted = 0usize;
        let mut at = 0;
        while at < n {
            let size = 4_800.min(n - at);
            let chunk: Vec<f32> =
                (at..at + size).map(|i| (0.5 * (2.0 * PI * 1700.0 * i as f64 / SAMPLE_RATE).sin()) as f32).collect();
            let out = filter.process(&chunk);
            // Output sample k goes with input sample k.
            if at > 2 * 48_000 {
                for (j, y) in out.iter().enumerate() {
                    let k = (emitted + j) as f64;
                    let want = 0.5 * (2.0 * PI * 1700.0 * k / SAMPLE_RATE).sin();
                    worst = worst.max((f64::from(*y) - want).abs());
                }
            }
            emitted += out.len();
            at += size;
        }
        assert!(worst < 0.002, "the largest error is {worst}");
    }

    #[test]
    fn centre_frequencies_outside_the_range_are_refused_with_a_clear_message() {
        for bad in [0.0, 100.0, 299.9, 23_000.1, 24_000.0, f64::NAN, f64::INFINITY, -1700.0] {
            let message = Bandpass::new(bad).err().unwrap_or_else(|| panic!("{bad} was accepted"));
            assert!(message.contains("centre_freq"), "{message}");
            assert!(message.contains("300") && message.contains("23000"), "{message}");
        }
        for good in [MIN_CENTRE_HZ, 1700.0, MAX_CENTRE_HZ] {
            assert!(Bandpass::new(good).is_ok(), "{good}");
            assert!(check_centre(good).is_ok(), "{good}");
        }
    }

    #[test]
    fn the_filter_remembers_its_centre() {
        assert_eq!(Bandpass::new(1500.0).unwrap().centre_hz(), 1500.0);
    }

    #[test]
    fn a_strong_signal_far_outside_the_band_is_removed_and_the_wanted_one_is_not() {
        // The wanted tone is weak; a tone ten times stronger, 1.5 kHz away,
        // is added. After filtering the unwanted one must be far below the
        // wanted one.
        let n = 24_000;
        let wanted = sine(1785.0, 0.05, n);
        let unwanted = sine(3300.0, 0.5, n);
        let mixed: Vec<f32> = wanted.iter().zip(&unwanted).map(|(a, b)| a + b).collect();
        let out = run(1700.0, &mixed);
        // Everything left that is not the wanted tone (allowing for its
        // slight loss) is leakage.
        let gain = 10f64.powf(gain_db(1700.0, 1785.0) / 20.0) as f32;
        let leak = (6_000..n - 6_000).map(|i| (out[i] - gain * wanted[i]).abs()).fold(0.0f32, f32::max);
        assert!(leak < 0.0005, "leakage {leak}");
    }
}
