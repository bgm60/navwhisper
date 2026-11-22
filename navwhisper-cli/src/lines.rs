//! Turns the stream of decoded characters into line events for the outputs.
//!
//! The decoder produces one long run of characters. The outputs (the
//! console, the text log, the database) want lines, each with the time it
//! started and the signal quality at that moment. The `LineAssembler` sits
//! between them and tells every output when a line starts, each character
//! on it, and when it ends.
//!
//! The rules, all copied from the Python program:
//!
//! * A line starts when its first character arrives. The clock and the
//!   signal quality are read at that moment, once per line.
//! * A carriage return (CR) or a line feed (LF) ends the line. It is part
//!   of the line, written before the line ends.
//! * CR followed by LF is one line ending: the LF is written but starts no
//!   new line.
//! * [`LineAssembler::end_line`] ends the line in progress as if a CR LF had
//!   arrived. It is used when the decoder's lock is released, so the next
//!   message does not carry on a half-finished line stamped with an old time.
//! * [`LineAssembler::close`] ends any unfinished line and closes every output.
//! * Optional strict mode ([`LineAssembler::with_strict_cr_lf`], the
//!   `strict_cr_lf` setting, off by default): a run of consecutive CR and LF
//!   characters is a line ending only if it holds at least one CR *and* one
//!   LF, in either order. A run with only CRs or only LFs is noise: each of
//!   its characters is written as a space and no line ends. To decide, the
//!   assembler holds the run back until the next ordinary character arrives
//!   (or the line is ended by [`LineAssembler::end_line`], or the session
//!   closes). With the mode off nothing is held and nothing changes.
//! * An output that returns an error is reported and dropped; the others
//!   carry on. Decoding never stops because a log file filled up.

use std::time::SystemTime;

/// What an output returns: `Err` carries a message for the user.
pub type SinkResult = Result<(), String>;

/// An output: something that receives lines as they are decoded.
///
/// A *trait* is Rust's way of saying "anything that can do these things".
/// The console, the text log and the database will each implement it, and
/// the assembler holds a list of them without caring which is which. Every
/// method except `name` has a default that does nothing, so an output only
/// writes the ones it needs (the console needs only `write`).
pub trait LineSink {
    /// A short name for warning messages.
    fn name(&self) -> &str;

    /// A line has started. `at` is the time and `quality` the 00 to 99 reading.
    fn line_start(&mut self, _at: SystemTime, _quality: u8) -> SinkResult {
        Ok(())
    }

    /// One character of the line, including the CR and LF that end it.
    fn write(&mut self, _ch: char) -> SinkResult {
        Ok(())
    }

    /// The line has ended.
    fn line_end(&mut self) -> SinkResult {
        Ok(())
    }

    /// The session is over: finish and release the file or database.
    fn close(&mut self) -> SinkResult {
        Ok(())
    }
}

pub struct LineAssembler {
    sinks: Vec<Box<dyn LineSink>>,
    clock: Box<dyn FnMut() -> SystemTime>,
    warn: Box<dyn FnMut(&str)>,
    /// A line has started and not yet ended.
    in_line: bool,
    /// The previous character was a CR.
    after_cr: bool,
    /// Strict CR/LF mode is on.
    strict: bool,
    /// Strict mode: the CR and LF characters of the current run that are
    /// still held back because the run has not yet shown both kinds.
    held: Vec<char>,
    /// Strict mode: the current run has shown both a CR and an LF, so the
    /// rest of it is passed straight through.
    confirmed: bool,
}

impl LineAssembler {
    /// An assembler that reads the real clock and prints warnings to stderr.
    pub fn new(sinks: Vec<Box<dyn LineSink>>) -> Self {
        LineAssembler {
            sinks,
            clock: Box::new(SystemTime::now),
            warn: Box::new(|message| eprintln!("{message}")),
            in_line: false,
            after_cr: false,
            strict: false,
            held: Vec::new(),
            confirmed: false,
        }
    }

    /// Turns strict CR/LF mode on or off (see the module notes).
    pub fn with_strict_cr_lf(mut self, on: bool) -> Self {
        self.strict = on;
        self
    }

    /// Replaces the clock (tests use a fixed one).
    pub fn with_clock(mut self, clock: impl FnMut() -> SystemTime + 'static) -> Self {
        self.clock = Box::new(clock);
        self
    }

    /// Replaces where warnings go (tests collect them).
    pub fn with_warn(mut self, warn: impl FnMut(&str) + 'static) -> Self {
        self.warn = Box::new(warn);
        self
    }

    /// Adds the next decoded character. `quality` is called only if this
    /// character starts a new line, because that is the only time the
    /// reading is wanted.
    pub fn feed(&mut self, ch: char, quality: impl FnOnce() -> u8) {
        // One reading serves every line this character ends up starting.
        let mut quality = Some(quality);
        let mut reading = None;
        let mut level = || *reading.get_or_insert_with(|| quality.take().map_or(0, |read| read()));
        if !self.strict {
            self.feed_plain(ch, &mut level);
            return;
        }
        if ch == '\r' || ch == '\n' {
            if self.confirmed {
                self.feed_plain(ch, &mut level);
                return;
            }
            self.held.push(ch);
            if self.held.contains(&'\r') && self.held.contains(&'\n') {
                // Both kinds are present: a real line ending. Pass the held
                // characters on exactly as they arrived.
                self.confirmed = true;
                for held in std::mem::take(&mut self.held) {
                    self.feed_plain(held, &mut level);
                }
            }
            return;
        }
        self.finish_run(&mut level);
        self.feed_plain(ch, &mut level);
    }

    /// Strict mode: the run of CR and LF characters has ended. If it never
    /// showed both kinds, each held character becomes a space (a run at the
    /// very start of a line therefore starts a line with spaces).
    fn finish_run(&mut self, level: &mut dyn FnMut() -> u8) {
        self.confirmed = false;
        let held = std::mem::take(&mut self.held);
        for _ in held {
            self.feed_plain(' ', level);
        }
    }

    /// Strict mode, at the end of a line or the session: settle the held run.
    /// Unlike `finish_run` this writes no spaces when no line is in progress,
    /// because the spaces would start a line only to end it at once.
    fn settle_run(&mut self) {
        if !self.held.is_empty() && !self.in_line {
            self.held.clear();
        }
        self.finish_run(&mut || 0);
    }

    fn feed_plain(&mut self, ch: char, quality: &mut dyn FnMut() -> u8) {
        if ch == '\n' && self.after_cr {
            // The second half of a CR LF pair: part of the line ending
            // already reported at the CR.
            self.after_cr = false;
            self.emit(|sink| sink.write(ch));
            return;
        }
        self.after_cr = false;

        if !self.in_line {
            let at = (self.clock)();
            let level = quality();
            self.emit(|sink| sink.line_start(at, level));
            self.in_line = true;
        }

        self.emit(|sink| sink.write(ch));

        if ch == '\r' || ch == '\n' {
            self.emit(|sink| sink.line_end());
            self.in_line = false;
            self.after_cr = ch == '\r';
        }
    }

    /// Ends the line in progress, if there is one, as if a CR LF had arrived.
    pub fn end_line(&mut self) {
        if self.strict {
            self.settle_run();
        }
        if self.in_line {
            // A line is in progress, so neither call starts a new one and
            // the quality is never read.
            self.feed_plain('\r', &mut || 0);
            self.feed_plain('\n', &mut || 0);
        }
    }

    /// Ends any unfinished line, then closes every output.
    pub fn close(&mut self) {
        if self.strict {
            self.settle_run();
        }
        if self.in_line {
            self.emit(|sink| sink.line_end());
            self.in_line = false;
        }
        for mut sink in std::mem::take(&mut self.sinks) {
            if let Err(error) = sink.close() {
                (self.warn)(&format!(
                    "[output warning] error closing {} ({error}) -- ignoring.",
                    sink.name()
                ));
            }
        }
    }

    /// Sends one event to every output. An output that fails is reported
    /// and removed.
    fn emit(&mut self, mut call: impl FnMut(&mut dyn LineSink) -> SinkResult) {
        let mut i = 0;
        while i < self.sinks.len() {
            match call(self.sinks[i].as_mut()) {
                Ok(()) => i += 1,
                Err(error) => {
                    let name = self.sinks[i].name().to_string();
                    (self.warn)(&format!(
                        "\n[output warning] {name} failed ({error}); output to it is disabled \
                         for the rest of this session."
                    ));
                    self.sinks.remove(i);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Recorder;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::time::{Duration, UNIX_EPOCH};

    /// An assembler with one recording output, and the recording.
    fn setup() -> (LineAssembler, Rc<RefCell<Vec<String>>>) {
        let rows = Rc::new(RefCell::new(Vec::new()));
        let assembler = LineAssembler::new(vec![Box::new(Recorder::new(&rows))]);
        (assembler, rows)
    }

    /// Feeds a string, reading the quality as `quality`.
    fn feed(assembler: &mut LineAssembler, text: &str, quality: u8) {
        for ch in text.chars() {
            assembler.feed(ch, || quality);
        }
    }

    fn rows(rows: &Rc<RefCell<Vec<String>>>) -> String {
        rows.borrow().join(" ")
    }

    #[test]
    fn text_without_a_line_ending_is_one_line_closed_at_the_end() {
        let (mut a, r) = setup();
        feed(&mut a, "AB", 40);
        assert_eq!(rows(&r), "S,40 W,65 W,66");
        a.close();
        assert_eq!(rows(&r), "S,40 W,65 W,66 E close");
    }

    #[test]
    fn a_cr_lf_pair_is_one_line_ending() {
        let (mut a, r) = setup();
        feed(&mut a, "A\r\nB", 7);
        // The LF is written but neither ends the line again nor starts one.
        assert_eq!(rows(&r), "S,7 W,65 W,13 E W,10 S,7 W,66");
    }

    #[test]
    fn a_lone_lf_ends_a_line() {
        let (mut a, r) = setup();
        feed(&mut a, "A\nB", 7);
        assert_eq!(rows(&r), "S,7 W,65 W,10 E S,7 W,66");
    }

    #[test]
    fn a_lone_cr_ends_a_line_and_the_next_text_starts_another() {
        let (mut a, r) = setup();
        feed(&mut a, "A\rB", 7);
        assert_eq!(rows(&r), "S,7 W,65 W,13 E S,7 W,66");
    }

    #[test]
    fn two_line_feeds_in_a_row_make_an_empty_line() {
        let (mut a, r) = setup();
        feed(&mut a, "\n\n", 3);
        assert_eq!(rows(&r), "S,3 W,10 E S,3 W,10 E");
    }

    #[test]
    fn the_quality_is_read_once_per_line_and_only_at_its_start() {
        let (mut a, _r) = setup();
        let reads = Cell::new(0);
        for ch in "AB\r\nCD\r\n".chars() {
            a.feed(ch, || {
                reads.set(reads.get() + 1);
                50
            });
        }
        assert_eq!(reads.get(), 2);
    }

    #[test]
    fn the_clock_is_read_once_per_line() {
        let rows_seen = Rc::new(RefCell::new(Vec::new()));
        let times = Rc::new(RefCell::new(Vec::new()));
        struct TimeSink(Rc<RefCell<Vec<u64>>>);
        impl LineSink for TimeSink {
            fn name(&self) -> &str {
                "TimeSink"
            }
            fn line_start(&mut self, at: SystemTime, _quality: u8) -> SinkResult {
                self.0.borrow_mut().push(at.duration_since(UNIX_EPOCH).unwrap().as_secs());
                Ok(())
            }
        }
        let tick = Rc::new(Cell::new(1000));
        let clock_tick = Rc::clone(&tick);
        let mut a = LineAssembler::new(vec![
            Box::new(TimeSink(Rc::clone(&times))),
            Box::new(Recorder::new(&rows_seen)),
        ])
        .with_clock(move || {
            clock_tick.set(clock_tick.get() + 1);
            UNIX_EPOCH + Duration::from_secs(clock_tick.get())
        });
        feed(&mut a, "AB\r\nCD\r\n", 1);
        // Two lines, so two readings, shared by both outputs.
        assert_eq!(*times.borrow(), vec![1001, 1002]);
    }

    #[test]
    fn end_line_acts_as_a_cr_lf() {
        let (mut a, r) = setup();
        feed(&mut a, "AB", 9);
        a.end_line();
        feed(&mut a, "C", 21);
        assert_eq!(rows(&r), "S,9 W,65 W,66 W,13 E W,10 S,21 W,67");
    }

    #[test]
    fn end_line_does_nothing_between_lines() {
        let (mut a, r) = setup();
        a.end_line();
        feed(&mut a, "A\r\n", 5);
        a.end_line();
        assert_eq!(rows(&r), "S,5 W,65 W,13 E W,10");
    }

    #[test]
    fn closing_twice_closes_each_output_once() {
        let (mut a, r) = setup();
        feed(&mut a, "A", 1);
        a.close();
        a.close();
        assert_eq!(rows(&r), "S,1 W,65 E close");
    }

    #[test]
    fn a_failing_output_is_dropped_and_the_others_carry_on() {
        struct Failing;
        impl LineSink for Failing {
            fn name(&self) -> &str {
                "Failing"
            }
            fn write(&mut self, _ch: char) -> SinkResult {
                Err("disk full".to_string())
            }
        }
        let recorded = Rc::new(RefCell::new(Vec::new()));
        let warnings = Rc::new(RefCell::new(Vec::<String>::new()));
        let collected = Rc::clone(&warnings);
        let mut a = LineAssembler::new(vec![Box::new(Failing), Box::new(Recorder::new(&recorded))])
            .with_warn(move |message| collected.borrow_mut().push(message.to_string()));
        feed(&mut a, "AB", 2);
        assert_eq!(rows(&recorded), "S,2 W,65 W,66", "the other output kept working");
        let warnings = warnings.borrow();
        assert_eq!(warnings.len(), 1, "it should be reported once, then dropped");
        assert!(warnings[0].contains("Failing failed (disk full)"), "{}", warnings[0]);
    }

    #[test]
    fn an_output_that_fails_to_close_is_reported() {
        struct BadClose;
        impl LineSink for BadClose {
            fn name(&self) -> &str {
                "BadClose"
            }
            fn close(&mut self) -> SinkResult {
                Err("locked".to_string())
            }
        }
        let warnings = Rc::new(RefCell::new(Vec::<String>::new()));
        let collected = Rc::clone(&warnings);
        let mut a = LineAssembler::new(vec![Box::new(BadClose)])
            .with_warn(move |message| collected.borrow_mut().push(message.to_string()));
        a.close();
        assert_eq!(warnings.borrow().len(), 1);
        assert!(warnings.borrow()[0].contains("error closing BadClose (locked)"));
    }
    // ----- strict CR/LF mode -------------------------------------------

    fn setup_strict() -> (LineAssembler, Rc<RefCell<Vec<String>>>) {
        let rows = Rc::new(RefCell::new(Vec::new()));
        let assembler = LineAssembler::new(vec![Box::new(Recorder::new(&rows))]).with_strict_cr_lf(true);
        (assembler, rows)
    }

    /// What the assembler records for `text`, in the given mode, then closed.
    fn recorded(strict: bool, text: &str) -> String {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let mut a = LineAssembler::new(vec![Box::new(Recorder::new(&seen))]).with_strict_cr_lf(strict);
        feed(&mut a, text, 7);
        a.close();
        rows(&seen)
    }

    #[test]
    fn strict_mode_is_off_unless_asked_for() {
        // `new` and `with_strict_cr_lf(false)` behave alike on any stream.
        let messy = "AB\rC\nD\r\r\nE\n\rF\n\n\rG\r";
        let (mut plain, a_rows) = setup();
        feed(&mut plain, messy, 7);
        plain.close();
        assert_eq!(rows(&a_rows), recorded(false, messy));
        // And the lone CR and LF still end lines.
        assert!(recorded(false, "A\rB\nC").matches('E').count() >= 2);
    }

    #[test]
    fn strict_mode_keeps_a_proper_line_ending_exactly_as_before() {
        for text in ["A\r\nB", "A\n\rB", "A\r\n\r\nB", "NNNN\r\n\nB", "A\r\r\nB", "A\n\n\rB", "\r\nA", "A\r\n"] {
            assert_eq!(recorded(true, text), recorded(false, text), "{text:?}");
        }
    }

    #[test]
    fn a_lone_lf_or_cr_becomes_a_space_and_the_line_carries_on() {
        assert_eq!(recorded(true, "A\nB"), "S,7 W,65 W,32 W,66 E close");
        assert_eq!(recorded(true, "A\rB"), "S,7 W,65 W,32 W,66 E close");
    }

    #[test]
    fn every_character_of_a_lone_run_becomes_its_own_space() {
        assert_eq!(recorded(true, "A\r\r\rB"), "S,7 W,65 W,32 W,32 W,32 W,66 E close");
        assert_eq!(recorded(true, "A\n\nB"), "S,7 W,65 W,32 W,32 W,66 E close");
    }

    #[test]
    fn a_run_with_both_kinds_is_a_line_ending_whichever_comes_first() {
        assert_eq!(recorded(true, "A\r\nB"), "S,7 W,65 W,13 E W,10 S,7 W,66 E close");
        assert_eq!(recorded(true, "A\n\rB"), "S,7 W,65 W,10 E S,7 W,13 E S,7 W,66 E close");
    }

    #[test]
    fn once_both_kinds_are_seen_the_rest_of_the_run_passes_through() {
        // The end of a message: NNNN, CR, two LF.
        assert_eq!(recorded(true, "NNNN\r\n\nA"), recorded(false, "NNNN\r\n\nA"));
        // Further CRs after the pair also stay as they are.
        assert_eq!(recorded(true, "A\r\n\r\r\nB"), recorded(false, "A\r\n\r\r\nB"));
    }

    #[test]
    fn two_runs_are_judged_separately() {
        // The first run is lone (space), the second is a proper ending.
        assert_eq!(recorded(true, "A\rB\r\nC"), "S,7 W,65 W,32 W,66 W,13 E W,10 S,7 W,67 E close");
        // The second is lone even though the first was proper.
        assert_eq!(recorded(true, "A\r\nB\rC"), "S,7 W,65 W,13 E W,10 S,7 W,66 W,32 W,67 E close");
    }

    #[test]
    fn a_lone_character_is_held_until_the_next_one_shows_what_it_is() {
        let (mut a, r) = setup_strict();
        feed(&mut a, "A\r", 7);
        assert_eq!(rows(&r), "S,7 W,65", "the CR must wait for its partner");
        feed(&mut a, "\n", 7);
        assert_eq!(rows(&r), "S,7 W,65 W,13 E W,10", "an LF confirms it");
    }

    #[test]
    fn a_held_run_at_the_end_of_the_session_is_written_as_spaces() {
        assert_eq!(recorded(true, "A\r"), "S,7 W,65 W,32 E close");
        assert_eq!(recorded(true, "A\n\n"), "S,7 W,65 W,32 W,32 E close");
        // A proper ending at the very end is not held.
        assert_eq!(recorded(true, "A\r\n"), recorded(false, "A\r\n"));
    }

    #[test]
    fn a_held_run_when_the_lock_is_released_is_written_before_the_line_is_ended() {
        let (mut a, r) = setup_strict();
        feed(&mut a, "AB\r", 9);
        a.end_line();
        feed(&mut a, "C", 21);
        assert_eq!(rows(&r), "S,9 W,65 W,66 W,32 W,13 E W,10 S,21 W,67");
    }

    #[test]
    fn a_held_run_with_no_line_in_progress_is_dropped_at_a_release_or_the_end() {
        // Nothing is written for it: spaces would only start a line to end it.
        let (mut a, r) = setup_strict();
        feed(&mut a, "\r", 4);
        a.end_line();
        assert_eq!(rows(&r), "");
        feed(&mut a, "\n", 4);
        a.close();
        assert_eq!(rows(&r), "close");
    }

    #[test]
    fn a_run_held_across_a_release_does_not_join_the_next_run() {
        // CR before the release and LF after it are not one ending.
        let (mut a, r) = setup_strict();
        feed(&mut a, "A\r", 3);
        a.end_line();
        feed(&mut a, "\nB", 3);
        a.close();
        assert_eq!(rows(&r), "S,3 W,65 W,32 W,13 E W,10 S,3 W,32 W,66 E close");
    }

    #[test]
    fn a_lone_run_at_the_start_starts_a_line_with_spaces() {
        assert_eq!(recorded(true, "\rA"), "S,7 W,32 W,65 E close");
    }

    #[test]
    fn strict_mode_still_reads_the_quality_once_per_line() {
        let (mut a, _r) = setup_strict();
        let reads = Cell::new(0);
        for ch in "AB\rCD\r\nEF\nGH\r\n".chars() {
            a.feed(ch, || {
                reads.set(reads.get() + 1);
                50
            });
        }
        // Two lines: "AB CD" and "EF GH".
        assert_eq!(reads.get(), 2);
    }

    #[test]
    fn strict_mode_never_changes_a_stream_that_has_no_lone_breaks() {
        // A pseudo-random stream of letters and proper endings only.
        let mut seed = 12345u32;
        let mut text = String::new();
        for _ in 0..2000 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            match (seed >> 16) % 8 {
                0 => text.push_str("\r\n"),
                1 => text.push_str("\r\n\r\n"),
                2 => text.push_str("\r\n\n"),
                3 => text.push_str("\n\r"),
                n => text.push((b'A' + n as u8) as char),
            }
        }
        assert_eq!(recorded(true, &text), recorded(false, &text));
    }
}
