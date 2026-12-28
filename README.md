# NavWhisper

A command-line decoder for NAVTEX, the maritime safety broadcast service. It
takes audio from a receiver, either live from a sound-card input or from a
WAV recording, and turns the 100-baud FSK signal (CCIR 476 / SITOR-B) into
text on the console, with optional timestamped logging to a text file and/or a
SQLite database.

It uses soft-decision combining of each character's two transmissions,
self-aligning bit and character synchronisation, and a weak-signal lock that
keeps producing usable text through fades and noise.

There is no graphical interface. Everything is controlled by a settings file
and a few command-line options.

## Building

You need the Rust toolchain (<https://rustup.rs>). Then, from this folder:

```
cargo build --release
```

The program is `target/release/navwhisper` (`navwhisper.exe` on Windows). To
install it somewhere on your path instead:

```
cargo install --path navwhisper-cli
```

SQLite is built into the program, so nothing else needs installing on Windows.
On Linux the sound library needs the ALSA headers (`libasound2-dev` on Debian
and Ubuntu, `alsa-lib-devel` on Fedora).

## Quick start

```
navwhisper --write-example-config           # write a settings file, navtex.toml
navwhisper --list-devices                   # the audio inputs, numbered
navwhisper --wav recording.wav              # decode a recording to the console
navwhisper live --config navtex.toml        # decode live, using the profile "live"
navwhisper live --check-config              # check the profile and what it needs
navwhisper live --config navtex.toml --level   # check the input level first
```

New to NavWhisper? `navwhisper --guide start` is a step-by-step introduction
that needs nothing but the program, and `navwhisper --guide settings` describes
every setting and option. `navwhisper --guide` lists all the topics.

`navwhisper --write-example-config` writes the ready-made example settings
(the same as `navtex.example.toml` in this repository) to `navtex.toml`, or to a
file name you give it; it never replaces an existing file. Edit the file, then
`navwhisper live --check-config` shows the settings the profile `live` resolves
to and checks that what they need is there, without opening the audio or
writing anything. Ctrl+C stops decoding cleanly: the current line is ended, the
logs are closed and the program exits with status 0. It prints `Stopped by
user.`, on the console normally and on the error stream in quiet mode.

## Command line

```
navwhisper [OPTIONS] [PROFILE]
```

| Option | Meaning |
|---|---|
| `PROFILE` | The profile (a `[section]`) to use from the settings file. |
| `--config PATH` | The settings file. Default `navtex.toml`. |
| `--wav FILE` | Decode this recording. It sets `mode = "file"`; with no profile, the defaults are used. |
| `--bandpass` | Filter the audio to a band 400 Hz wide around `centre_freq` before decoding, as `bandpass = true` does. See "Band-pass filter" below. |
| `--no-bandpass` | Decode the audio as it is, even if the profile says `bandpass = true`. |
| `--strict-cr-lf` | Show a CR or LF without its partner as a space, as `strict_cr_lf = true` does (the default). |
| `--no-strict-cr-lf` | End a line at every CR or LF, as `strict_cr_lf = false` does. |
| `--idle-test` | Print nothing for a damaged idle pair, as `idle_test = true` does (the default). |
| `--no-idle-test` | Print something for a damaged idle pair (the older rule), as `idle_test = false` does. |
| `--min-quality N[:M]` | Print nothing while the signal quality is poor: start at N, stop below M (default 12:8). 0 prints everything. As `min_quality` and `min_quality_hold`. |
| `-q`, `--quiet` | No status messages and no decoded text on the console. Needs `log_dir` or `db_file`. Errors and warnings are still shown. |
| `--no-quiet` | Show messages and text even if the profile says `quiet = true`. |
| `--frequency KHZ` | Label the logs with the radio frequency in kHz (for example `518`). It does not tune anything. See "Frequency label" below. |
| `--guide [TOPIC]` | Show the built-in guide: with no topic, the list of topics; with one, that topic (try `--guide start`). Needs no settings file. |
| `--write-example-config [FILE]` | Write the example settings file, `navtex.toml` if no name is given, and exit. An existing file is never replaced (exit status 1). |
| `--check-config` | Show the settings the profile resolves to, each marked `(default)` or `(command line)` where it did not come from the file, and check that what they need is there: the recording can be read, the sound input exists and can record at `sample_rate`, the log folder and the database are usable, and the database was last used for the same frequency label. Then exit: status 0 if there are no problems (warnings are allowed), 1 if there is a problem. Nothing is opened for audio and nothing is written or changed. Not allowed with `--level`. |
| `--list-devices` | List the audio input devices and exit. |
| `--level` | Show a live input-level meter and the signal quality instead of the text; nothing is logged. Works with live audio or `--wav`. Not allowed with quiet. |
| `-h`, `--help`, `-V`, `--version` | Help and version. |

Options override the profile.

**Exit status:** 0 on success (including a stop with Ctrl+C); 1 if the audio or
an output cannot be read or written, or the audio input fails (a recording that
ends early is decoded as far as it goes, then reported); 2 for a mistake on the
command line or in the settings.

## Settings file

The file is TOML. Each `[section]` is a self-contained profile; a key that is
left out takes its default. Text in single quotes is taken literally, which is
the easiest way to write a Windows path.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `mode` | `"live"` or `"file"` | `"live"` | Where the audio comes from. |
| `wav_file` | text | none | The recording to decode. Required when `mode = "file"`. |
| `device` | number or text | system default | Live input: its number in `--list-devices`, or part of its name (capitals do not matter). If part of a name matches several devices, give more of it. |
| `log_dir` | text | none | Folder for the text log (created if missing). |
| `db_file` | text | none | SQLite database for the decoded lines. |
| `quiet` | true/false | false | As `--quiet`. |
| `sample_rate` | number | 48000 | The rate the sound input is opened at, 8000 to 384000 Hz; the audio is converted to 48000 Hz for decoding. Not used for recordings, which have their own rate. A rate below 48000 Hz limits how high `centre_freq` can be (the top tone must be below 0.4 times the rate). |
| `frequency` | number | none | The radio frequency in kHz, used only as a label (see "Frequency label"). 424, 486, 490, 518 and 4209.5 are the known NAVTEX frequencies; any other positive number is accepted with a warning. |
| `centre_freq` | number | 1700.0 | Hz, the midpoint of the mark and space tones. They are always 170 Hz apart, so mark = centre + 85 and space = centre - 85. |
| `tones_inverted` | true/false | false | True if the mark tone is the lower one. |
| `bandpass` | true/false | false | Filter the audio to a band 400 Hz wide, centred on `centre_freq`, before decoding (see "Band-pass filter"). As `--bandpass`. |
| `strict_cr_lf` | true/false | true | A CR or LF ends a line only when the other one comes straight after it (either order); on its own it is shown as a space. Stops weak decodes breaking into many short lines. As `--strict-cr-lf`. |
| `idle_test` | true/false | true | Print nothing for a pair of characters that the soft values explain better as idle (phasing) than as any real character. Removes most stray W, A and ~ on weak signals. As `--idle-test`. |
| `min_quality` | number | 12 | Print nothing until the signal quality reading (0 to 99) reaches this number. Below about 10 almost nothing decodes into readable text. 0 prints everything. As `--min-quality`. |
| `min_quality_hold` | number | 8 | Once printing, carry on until the quality falls below this number (0 to `min_quality`), so a reading that wobbles does not chop the text up. |
| `loop_gain` | number | 0.05 | Gain of the bit-clock loop. |
| `signal_quality_window` | number | 100 | How many bit decisions are averaged for the 00-99 quality reading. |

### Keys from the Python program's settings files

An existing Python `navtex.toml` can be used as it is. These keys are accepted
but have no effect, and each gives a warning: `weak_signal_lock = true`,
`engine`, `window_type = "hamming"`, `oversample = 8`, `sync_window`,
`char_acquire_threshold`, `char_drop_threshold`, `char_switch_margin`,
`min_groups_for_acquire`, `fec_acquire_threshold`, `fec_switch_margin`,
`min_samples_for_rate`, `rate_window`, `lock_window` and
`phasing_burst_threshold`. The old name `signal_strength_window` still works
for `signal_quality_window`, with a warning.

These ask for something this program does not do, so they are refused:
`weak_signal_lock = false`, any `window_type` other than `"hamming"`, any
`oversample` other than 8.
`mark_freq` and `space_freq` are no longer used; set `centre_freq` and
`tones_inverted` instead.

## Band-pass filter

`bandpass = true` (or `--bandpass`) filters the audio before it is decoded,
for a receiver that passes a wide band of audio. The pass band is 400 Hz wide,
centred on `centre_freq` (1500 to 1900 Hz for the default 1700 Hz): flat to
better than 0.1 dB within 150 Hz of the centre, 3 dB down at 200 Hz, 60 dB
down at 294 Hz. The shape is that of the 400 Hz CW filter in SDR Console. If
the receiver already filters this narrowly, the filter adds nothing, and it is
off by default. It does not remove a steady carrier or sideband that is inside
the band.

`centre_freq` must be between 300 and 23000 Hz when the filter is on. The
filter delays the audio by about 18 ms and uses less than 0.2 per cent of one
processor core.

## Audio input

A WAV recording at any rate from 8000 to 384000 Hz is converted to 48000 Hz
as it is read, using the rate in the file's header (a usual rate such as 44100
or 96000 Hz; an unusual one is refused). A sound input is opened at
`sample_rate` and converted in the same way. WAV files may hold 8, 16, 24 or 32-bit
integer or 32-bit float samples; several channels are averaged to one.

Live input uses the system's audio library (WASAPI on Windows, which is the
one it is used and tested with; ALSA on Linux and CoreAudio on macOS should work
too), so the device list holds only what the system offers for recording. `--list-devices` shows the usual sample rates each device can record at. If a device cannot record at `sample_rate`, the error lists the rates that would work: set `sample_rate` to one of them, or change the device's format in the system's sound settings.
If the device disappears while running, the logs are closed and the program
exits with status 1.

The program asks the sound system for a buffer of a tenth of a second (the
default on Windows is about a hundredth), and runs its audio thread at raised
priority, so that a busy moment on the computer does not lose audio. If the
device refuses the larger buffer, its own default is used.

If audio is lost anyway, a warning is shown on its own line, with the UTC time:

```
2026-10-28 03:14:07 UTC: warning: audio buffer overrun: some audio may have been lost
2026-10-28 03:15:07 UTC: warning: audio buffer overrun: 6 more in the last 60 s
```

The first overrun is reported at once; others in the next minute are counted
and summarised, so a burst does not flood the console. Warnings go to the
error stream, so they are shown even in quiet mode.

Use `--level` to set the receiver's output level. The bar should sit about
half way, and `CLIP` must not appear. When a signal is present the decoder
shows `Locked` and a quality reading.

## What is written

**Console.** The decoded text, exactly as received, preceded by status lines
(`Decoding file:`, `Listening on ...`, `Logging ...`). The 00-99 signal quality
is not shown on the console; it is in the logs.

**Text log.** One file per run, named `navtex_YYYYMMDD_HHMMSSZ.txt` after the
UTC start time. It begins with a short header of `#` lines. Each line of text is
prefixed `[YYYYMMDD HH:MM:SS QQ] `, the UTC time the line started and its signal
quality 00-99. The file is flushed at the end of every line and forced to disk
once an hour. If a write fails, the file is reopened once; if that fails too,
file logging is switched off with a warning and decoding continues.

**Database.** Table `navtex_log` with the columns `id`, `utc_timestamp`
(`YYYY-MM-DD HH:MM:SS`, UTC), `signal_strength` (the 00-99 quality, under its
old column name) and `text_output`, with an index on the timestamp. Lines with
no text are not stored. The database is opened in WAL mode with a ten-second
busy timeout; an existing database is appended to. If the connection fails it
is reopened once, then database logging is switched off with a warning.

**Frequency label.** The decoder works on the audio tones and does not know
which radio frequency they came from, so the frequency is only a label that you
supply, with `frequency = 518` in a profile or `--frequency 518` on the command
line (the command line wins). It is shown as `Frequency: 518 kHz` when decoding
starts, written to the text log header as `# Frequency: 518 kHz`, and recorded
in the database (below). With no label nothing is shown or written in those
places. A frequency other than 424, 486, 490, 518 or 4209.5 kHz gives a warning
but is used as given.

**Run information.** Each time the program starts logging to a database it adds
a row to a second table, `run_info`, with the time the run started
(`started_utc`, UTC), the label (`frequency_khz`, NULL if the run had none), the
audio `centre_freq_hz`, `tones_inverted` (0 or 1), `bandpass` (0 or 1: whether
the band-pass filter was on), `input_rate_hz` (the sample rate of the audio as
it came in), `strict_cr_lf` (0 or 1: whether strict CR/LF handling was on) and
the `program_version`. The `navtex_log` table
is not changed, and an existing database gains `run_info` on its next run. A
`run_info` table from before the band-pass filter existed gains the `bandpass`
column on its next run, and its old rows read 0; one from before the input rate
was recorded gains `input_rate_hz`, and its old rows read NULL (not known); one
from before `strict_cr_lf` existed gains that column, and its old rows read 0. The
text log header has a `# Band-pass filter: 1500 to 1900 Hz` line when the
filter is on, and none when it is off, a `# Strict CR/LF: on` or
`# Strict CR/LF: off` line (always), and a
`# Input sample rate: 44100 Hz (converted to 48000 Hz)` line when the audio was
not at 48000 Hz. Keep one database per frequency: if a run's label
differs from the one the database was last used for (or the run has no label
though the database was labelled before), a warning is shown, even in quiet
mode, before any lines are added. The run still goes ahead.

**Signal quality** is the average confidence of the last 100 bit decisions
(`signal_quality_window`), scaled so that an average of 0.50 or less reads 00
and 0.92 or more reads 99.

## Tests

```
cargo test --release
```

The tests compare the Rust code with reference files in `test-vectors/`, which
were captured from the original Python decoder (the front end, the bit
decisions, the lock, the characters, the lines, the quality readings, the
text-log and database contents, the settings loader and its messages, and the
WAV reader), and test the program itself by running it. The reference files are
data, and nothing needs Python to run the tests.

## Message report

`tools/navtex_report.py` is a separate Python script (Python 3, nothing to
install) that reports how well the NAVTEX messages in a decoder database were
received: how many have an intact `ZCZC` header, how many end with `NNNN`, and
how noisy they are. It opens the database read-only, so it is safe to run
while the decoder is writing to it. Markers that arrived in figures mode
(`+:+:` for `ZCZC`, `,,,,` for `NNNN`) are recognised too, and the header after
a shifted `ZCZC` is decoded back to letters (the raw header is kept alongside).
A `ZCZC` with one unreadable character (such as `ZC~C`) is accepted as a start
only when a valid header follows it on the same line.

```
python tools/navtex_report.py 490kHz.db
python tools/navtex_report.py 490kHz.db --since 2026-10-01 --examples 3 --csv messages.csv
python tools/navtex_report.py 490kHz.db --since 2026-10-01 --format log.txt
python tools/test_navtex_report.py
```

`--format FILE` also writes the whole log with each message marked out under a
`>>>` line (rows outside messages go under `>>> FRAGMENT`).

See the top of the script for what the categories mean.

## Layout

| Folder | Contents |
|---|---|
| `navwhisper-core/` | The decoder: front end, tone detection, bit clock, soft lock, character set. No dependencies. |
| `navwhisper-cli/` | The program: settings, band-pass filter, quality meter, line assembly, console, text log, database, WAV and live audio, level meter. |
| `tools/` | Analysis scripts that read the decoder's databases (Python). |
| `test-vectors/` | Reference recordings and the expected results. |

## Licence

GNU General Public Licence, version 3 or later. See `LICENSE`.
