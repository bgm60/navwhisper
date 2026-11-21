//! WAV file input.
//!
//! Reads a recording a block at a time, so a recording many hours long never
//! has to fit in memory, and gives the decoder mono `f32` samples exactly as
//! the Python program's `FileSource` does:
//!
//! * integer samples are divided by 2^(bits-1) (so 16-bit values are
//!   divided by 32768, and the results lie between -1 and just under +1);
//!   8-bit samples are centred on 128 first; 32-bit float samples are used as they are;
//! * more than one channel is averaged to mono, adding in single precision
//!   in channel order and dividing by the channel count, like numpy's `mean`;
//! * a recording at another sample rate is converted to the decoder's 48 kHz
//!   as it is read (see [`crate::resample`]), using the rate in the file's own
//!   header; at 48 kHz the samples are passed on unchanged.
//!
//! Supported: WAV files holding 8, 16, 24 or 32-bit integer samples or 32-bit
//! float samples. Other file types and sample formats are reported as errors.

use crate::resample::{Resampler, OUTPUT_RATE};
use crate::source::AudioSource;
use hound::{SampleFormat, WavReader};
use std::fs::File;
use std::io::BufReader;

/// Frames read at a time, as in the Python program.
pub const BLOCK_FRAMES: usize = 4096;

pub struct WavSource {
    path: String,
    reader: WavReader<BufReader<File>>,
    format: SampleFormat,
    bits: u16,
    channels: usize,
    block_frames: usize,
    /// The sample rate in the file's header.
    input_rate: u32,
    resampler: Resampler,
    /// An error found part-way through a block, reported after the samples
    /// read before it have been handed over.
    pending_error: Option<String>,
    /// The end of the file has been reached; what is left is the resampler's
    /// last samples (in `tail`) and then the error, if any, or the end.
    finished: bool,
    tail: Vec<f32>,
}

impl WavSource {
    /// Opens a WAV file, checking that it is a supported format and that its
    /// sample rate can be converted to 48 kHz.
    pub fn open(path: &str) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("cannot open {path}: {e}"))?;
        let reader = WavReader::new(BufReader::new(file)).map_err(|e| describe(path, &e))?;
        let spec = reader.spec();
        let supported = match spec.sample_format {
            SampleFormat::Int => matches!(spec.bits_per_sample, 8 | 16 | 24 | 32),
            SampleFormat::Float => spec.bits_per_sample == 32,
        };
        if !supported {
            return Err(describe(path, &hound::Error::Unsupported));
        }
        let resampler = Resampler::new(spec.sample_rate).map_err(|reason| format!("{path}: {reason}"))?;
        Ok(WavSource {
            path: path.to_string(),
            reader,
            format: spec.sample_format,
            bits: spec.bits_per_sample,
            channels: usize::from(spec.channels),
            block_frames: BLOCK_FRAMES,
            input_rate: spec.sample_rate,
            resampler,
            pending_error: None,
            finished: false,
            tail: Vec::new(),
        })
    }

    /// True if the recording is converted from another rate to 48 kHz.
    pub fn is_resampled(&self) -> bool {
        self.input_rate != OUTPUT_RATE
    }

    /// Changes how many frames are read at a time (tests use small blocks).
    pub fn with_block_frames(mut self, frames: usize) -> Self {
        self.block_frames = frames.max(1);
        self
    }

    /// Reads up to one block of frames, turning each sample into `f32` with
    /// `convert` and averaging the channels. Returns the samples and, if the
    /// file turned out to be damaged, the problem. A frame that is only
    /// partly there is dropped.
    fn read_block<S: hound::Sample>(&mut self, convert: impl Fn(S) -> f32) -> (Vec<f32>, Option<String>) {
        let channels = self.channels;
        let mut block = Vec::with_capacity(self.block_frames);
        let mut problem = None;
        let mut samples = self.reader.samples::<S>();
        'frames: for _ in 0..self.block_frames {
            let mut sum = 0.0_f32;
            for channel in 0..channels {
                match samples.next() {
                    Some(Ok(sample)) => {
                        let value = convert(sample);
                        // numpy starts a sum from the first value, not from 0.0.
                        sum = if channel == 0 { value } else { sum + value };
                    }
                    Some(Err(error)) => {
                        problem = Some(format!(
                            "{}: the file ended early or is damaged ({error})",
                            self.path
                        ));
                        break 'frames;
                    }
                    None => break 'frames,
                }
            }
            block.push(if channels == 1 { sum } else { sum / channels as f32 });
        }
        (block, problem)
    }
}

impl AudioSource for WavSource {
    fn description(&self) -> String {
        format!("WAV file '{}'", self.path)
    }

    /// The sample rate in the recording's header.
    fn input_rate(&self) -> u32 {
        self.input_rate
    }

    fn next_chunk(&mut self) -> Result<Option<Vec<f32>>, String> {
        loop {
            if self.finished {
                // The resampler's last samples, then the error (if the file
                // was damaged), then the end.
                if !self.tail.is_empty() {
                    return Ok(Some(std::mem::take(&mut self.tail)));
                }
                return match self.pending_error.take() {
                    Some(error) => Err(error),
                    None => Ok(None),
                };
            }
            let (block, problem) = match self.format {
                SampleFormat::Float => self.read_block::<f32>(|sample| sample),
                SampleFormat::Int => {
                    // A power of two, so the scaling is exact.
                    let scale = 1.0 / (1_u64 << (self.bits - 1)) as f32;
                    self.read_block::<i32>(move |sample| sample as f32 * scale)
                }
            };
            if problem.is_some() || block.len() < self.block_frames {
                self.finished = true; // the end of the data, or the damage
                self.pending_error = problem;
            }
            let converted = self.resampler.process(&block);
            if self.finished {
                self.tail = self.resampler.finish();
            }
            // A short block can give nothing yet while the resampler waits
            // for more: read on.
            if !converted.is_empty() {
                return Ok(Some(converted));
            }
        }
    }
}

/// A readable message for a problem found while opening a file.
fn describe(path: &str, error: &hound::Error) -> String {
    match error {
        hound::Error::FormatError(detail) => format!("{path}: not a readable WAV file ({detail})"),
        hound::Error::Unsupported => format!(
            "{path}: unsupported WAV format (only 8, 16, 24 and 32-bit integer and 32-bit float \
             samples are supported)"
        ),
        hound::Error::IoError(io) => format!("{path}: cannot read the file ({io})"),
        other => format!("{path}: not a readable WAV file ({other})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{self, TempDir};

    fn read_all(mut source: WavSource) -> Vec<f32> {
        let mut out = Vec::new();
        while let Some(chunk) = source.next_chunk().expect("read error") {
            out.extend(chunk);
        }
        out
    }

    fn format_path(name: &str, extension: &str) -> String {
        testutil::vector_path("wav_formats", &format!("{name}.{extension}"))
    }

    /// The samples Python's FileSource gets from the file, from `<name>.f32`.
    fn python_samples(name: &str) -> Vec<f32> {
        let bytes = std::fs::read(format_path(name, "f32")).expect("cannot read the reference samples");
        bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect()
    }

    const FORMATS: [&str; 9] = [
        "mono_u8", "mono_16", "stereo_16", "three_16", "mono_24", "stereo_24", "mono_32",
        "mono_float", "stereo_float",
    ];

    /// The main test: every sample format and channel count must give exactly
    /// the same float values as Python, bit for bit.
    #[test]
    fn every_format_gives_python_samples_exactly() {
        for name in FORMATS {
            let source = WavSource::open(&format_path(name, "wav")).expect(name);
            let got = read_all(source);
            let want = python_samples(name);
            assert_eq!(got.len(), want.len(), "{name}: number of samples");
            for (k, (g, w)) in got.iter().zip(&want).enumerate() {
                assert_eq!(g.to_bits(), w.to_bits(), "{name}: sample {k}: got {g}, Python {w}");
            }
            println!("{name}: {} samples identical to Python", want.len());
        }
    }

    #[test]
    fn the_block_size_does_not_change_the_samples() {
        for name in ["stereo_16", "three_16", "mono_24"] {
            let want = python_samples(name);
            for block in [1, 7, 1000, 4096, 10_000] {
                let source = WavSource::open(&format_path(name, "wav")).unwrap().with_block_frames(block);
                assert_eq!(read_all(source), want, "{name}: block of {block} frames");
            }
        }
    }

    #[test]
    fn the_reference_files_cover_the_extremes() {
        // Sample 0 is zero and sample 1 is full-scale negative in every file.
        for name in FORMATS {
            let want = python_samples(name);
            assert_eq!(want[0], 0.0, "{name}");
            assert_eq!(want[1], -1.0, "{name}");
        }
    }

    #[test]
    fn it_describes_the_file() {
        let source = WavSource::open(&format_path("mono_16", "wav")).unwrap();
        assert!(source.description().starts_with("WAV file '"));
        assert!(source.description().ends_with("mono_16.wav'"));
    }

    // ----- problems -----

    /// Writes a WAV with `frames` frames of a ramp, in the given format.
    fn write_wav(path: &std::path::Path, rate: u32, channels: u16, frames: usize) {
        let spec = hound::WavSpec {
            channels,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(path, spec).unwrap();
        for i in 0..frames * usize::from(channels) {
            writer.write_sample((i % 3000) as i16).unwrap();
        }
        writer.finalize().unwrap();
    }

    /// Writes a mono 16-bit WAV at `rate` holding a 1700 Hz tone, `frames` long.
    fn write_tone(path: &std::path::Path, rate: u32, frames: usize) {
        let spec = hound::WavSpec { channels: 1, sample_rate: rate, bits_per_sample: 16, sample_format: SampleFormat::Int };
        let mut writer = hound::WavWriter::create(path, spec).unwrap();
        for i in 0..frames {
            let phase = 2.0 * std::f64::consts::PI * 1700.0 * i as f64 / f64::from(rate);
            writer.write_sample((16_000.0 * phase.sin()) as i16).unwrap();
        }
        writer.finalize().unwrap();
    }

    #[test]
    fn a_recording_at_another_rate_is_converted_to_48000_using_its_own_header_rate() {
        let dir = TempDir::new();
        for rate in [44_100u32, 96_000, 8_000, 22_050] {
            let path = dir.path().join(format!("tone{rate}.wav"));
            let frames = rate as usize; // one second
            write_tone(&path, rate, frames);
            let source = WavSource::open(path.to_str().unwrap()).unwrap();
            assert_eq!(source.input_rate(), rate);
            assert!(source.is_resampled());
            let out = read_all(source);
            assert_eq!(out.len(), 48_000, "{rate} Hz: one second in, one second out");
            // The tone is still 1700 Hz and in step with the exact sine (16000/32768 amplitude).
            let worst = (2_000..out.len() - 2_000)
                .map(|k| {
                    let want = 16_000.0 / 32_768.0 * (2.0 * std::f64::consts::PI * 1700.0 * k as f64 / 48_000.0).sin();
                    (f64::from(out[k]) - want).abs()
                })
                .fold(0.0, f64::max);
            assert!(worst < 3.0e-4, "{rate} Hz: largest error {worst:.2e}");
        }
    }

    #[test]
    fn a_recording_at_48000_is_not_resampled() {
        let source = WavSource::open(&format_path("mono_16", "wav")).unwrap();
        assert_eq!(source.input_rate(), 48_000);
        assert!(!source.is_resampled());
    }

    #[test]
    fn the_converted_audio_does_not_depend_on_the_block_size() {
        let dir = TempDir::new();
        let path = dir.path().join("blocks.wav");
        write_tone(&path, 44_100, 30_000);
        let whole = read_all(WavSource::open(path.to_str().unwrap()).unwrap());
        assert_eq!(whole.len(), (30_000u64 * 160).div_ceil(147) as usize);
        for block in [1, 7, 147, 1000, 100_000] {
            let mut source = WavSource::open(path.to_str().unwrap()).unwrap().with_block_frames(block);
            let mut out = Vec::new();
            while let Some(chunk) = source.next_chunk().unwrap() {
                assert!(!chunk.is_empty(), "block of {block} frames: an empty chunk was returned");
                out.extend(chunk);
            }
            assert_eq!(out, whole, "block of {block} frames");
        }
    }

    #[test]
    fn a_rate_that_cannot_be_converted_is_an_error_naming_the_file_and_the_rate() {
        let dir = TempDir::new();
        for (rate, wanted) in [(4_000u32, "4000 Hz"), (44_101, "44101 Hz"), (500_000, "500000 Hz")] {
            let path = dir.path().join("rate.wav");
            write_wav(&path, rate, 1, 100);
            let error = WavSource::open(path.to_str().unwrap()).err().expect("should be refused");
            assert!(error.starts_with(path.to_str().unwrap()) && error.contains(wanted), "{error}");
            assert!(error.contains("48000 Hz"), "{error}");
        }
    }

    #[test]
    fn a_damaged_recording_at_another_rate_gives_all_it_can_before_the_error() {
        let dir = TempDir::new();
        let path = dir.path().join("cut44.wav");
        write_wav(&path, 44_100, 1, 10_000);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.truncate(44 + 2 * 6000 + 1); // 6,000 whole frames and half of the next
        std::fs::write(&path, &bytes).unwrap();
        let mut source = WavSource::open(path.to_str().unwrap()).unwrap().with_block_frames(1000);
        let mut out = 0;
        let error = loop {
            match source.next_chunk() {
                Ok(Some(chunk)) => out += chunk.len(),
                Ok(None) => panic!("the damage should have been reported"),
                Err(error) => break error,
            }
        };
        assert_eq!(out, (6000u64 * 160).div_ceil(147) as usize, "everything that was read comes out, the end included");
        assert!(error.contains("the file ended early or is damaged"), "{error}");
        assert_eq!(source.next_chunk(), Ok(None));
    }

    #[test]
    fn a_missing_file_is_an_error() {
        let dir = TempDir::new();
        let path = dir.path().join("nothing.wav");
        let error = WavSource::open(path.to_str().unwrap()).err().expect("should fail");
        assert!(error.starts_with("cannot open "), "{error}");
    }

    #[test]
    fn a_file_that_is_not_a_wav_is_an_error() {
        let dir = TempDir::new();
        let path = dir.path().join("text.wav");
        std::fs::write(&path, "this is not audio at all, it is just some text").unwrap();
        let error = WavSource::open(path.to_str().unwrap()).err().expect("should fail");
        assert!(error.contains("not a readable WAV file"), "{error}");
        // And an empty file.
        std::fs::write(&path, "").unwrap();
        assert!(WavSource::open(path.to_str().unwrap()).is_err());
    }

    #[test]
    fn an_unsupported_sample_format_is_an_error() {
        // 64-bit float, which libsndfile reads but this program does not.
        let dir = TempDir::new();
        let path = dir.path().join("float64.wav");
        let mut bytes = Vec::new();
        let data_len = 8u32 * 10;
        bytes.extend(b"RIFF");
        bytes.extend((36 + data_len).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16u32.to_le_bytes());
        bytes.extend(3u16.to_le_bytes()); // IEEE float
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(48_000u32.to_le_bytes());
        bytes.extend((48_000u32 * 8).to_le_bytes());
        bytes.extend(8u16.to_le_bytes());
        bytes.extend(64u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend(data_len.to_le_bytes());
        bytes.extend(vec![0u8; data_len as usize]);
        std::fs::write(&path, bytes).unwrap();
        let error = WavSource::open(path.to_str().unwrap()).err().expect("should be refused");
        // The reader library turns this away itself ("bits per sample is not 32");
        // if it ever let it through, our own check says "unsupported WAV format".
        assert!(
            error.contains("bits per sample") || error.contains("unsupported WAV format"),
            "{error}"
        );
    }

    #[test]
    fn an_empty_recording_gives_no_samples() {
        let dir = TempDir::new();
        let path = dir.path().join("empty.wav");
        write_wav(&path, 48_000, 2, 0);
        let mut source = WavSource::open(path.to_str().unwrap()).unwrap();
        assert_eq!(source.next_chunk(), Ok(None));
        assert_eq!(source.next_chunk(), Ok(None), "asking again is harmless");
    }

    #[test]
    fn a_recording_shorter_than_one_block_is_delivered_whole() {
        let dir = TempDir::new();
        let path = dir.path().join("short.wav");
        write_wav(&path, 48_000, 1, 10);
        let mut source = WavSource::open(path.to_str().unwrap()).unwrap();
        let chunk = source.next_chunk().unwrap().unwrap();
        assert_eq!(chunk.len(), 10);
        assert_eq!(source.next_chunk(), Ok(None));
    }

    #[test]
    fn a_truncated_file_gives_its_whole_frames_and_then_an_error() {
        let dir = TempDir::new();
        let path = dir.path().join("cut.wav");
        write_wav(&path, 48_000, 2, 10_000); // 40,000 bytes of data after a 44-byte header
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.truncate(44 + 4 * 6000 + 2); // 6,000 whole frames and half of the next
        std::fs::write(&path, &bytes).unwrap();

        let mut source = WavSource::open(path.to_str().unwrap()).unwrap();
        let mut frames = 0;
        let error = loop {
            match source.next_chunk() {
                Ok(Some(chunk)) => frames += chunk.len(),
                Ok(None) => panic!("the damage should have been reported"),
                Err(error) => break error,
            }
        };
        assert_eq!(frames, 6000, "all whole frames, and not the partial one");
        assert!(error.contains("the file ended early or is damaged"), "{error}");
        assert_eq!(source.next_chunk(), Ok(None), "finished after the error");
    }
}
