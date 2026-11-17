# NAVTEX Decoder
# Copyright (C) 2026 Brian Martlew
# SPDX-License-Identifier: GPL-3.0-or-later

"""
Tests for navtex_fragments.py. Run from anywhere:

    python tools/test_navtex_fragments.py

They build small databases of their own, so nothing else is needed.
"""

import contextlib
import hashlib
import io
import os
import sqlite3
import sys
import tempfile
import unittest
from datetime import datetime
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import navtex_fragments as frag  # noqa: E402
import navtex_report as report  # noqa: E402
from navtex_shift import flip  # noqa: E402

WORDS = {"PROHIBITED", "NAVIGATION", "WARNING", "WESTERLY"}
FRAGMENTS = frag.fragments_of(WORDS)


def make_db(rows):
    """A database file with the given (id, time, quality, text) rows."""
    handle, path = tempfile.mkstemp(suffix=".db")
    os.close(handle)
    connection = sqlite3.connect(path)
    connection.execute("CREATE TABLE navtex_log (id INTEGER PRIMARY KEY, utc_timestamp TEXT NOT NULL, "
                       "signal_strength INTEGER NOT NULL, text_output TEXT NOT NULL)")
    connection.executemany("INSERT INTO navtex_log VALUES (?, ?, ?, ?)", rows)
    connection.commit()
    connection.close()
    return path


def rows(*items, start=0, quality=10):
    """Rows from texts, or (text, quality) pairs, three seconds apart."""
    out = []
    for n, item in enumerate(items):
        text, q = item if isinstance(item, tuple) else (item, quality)
        seconds = start + 3 * n
        out.append((n + 1, f"2026-11-07 10:{seconds // 60:02d}:{seconds % 60:02d}", q, text))
    return out


def lines_of(*items, quality=10):
    return [report.Line(i, datetime.strptime(t, "%Y-%m-%d %H:%M:%S"), q, x) for i, t, q, x in rows(*items, quality=quality)]


def run_main(*args):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = frag.main(list(args))
    return code, out.getvalue(), err.getvalue()


class Pieces(unittest.TestCase):
    def test_a_word_has_one_piece_per_position(self):
        self.assertEqual(frag.windows("PROHIBITED"), {"PROHI", "ROHIB", "OHIBI", "HIBIT", "IBITE", "BITED"})
        self.assertEqual(frag.windows("ABCDE"), {"ABCDE"})
        self.assertEqual(frag.windows("ABCD"), set())

    def test_matches_and_pieces_are_counted_in_each_run_of_letters(self):
        self.assertEqual(frag.count_pieces("PROHIBITED", FRAGMENTS), (6, 6))
        self.assertEqual(frag.count_pieces("~PRO~IBITE~", FRAGMENTS), (1, 1))     # only IBITE is long enough
        self.assertEqual(frag.count_pieces("XQXQXQ", FRAGMENTS), (0, 2))
        self.assertEqual(frag.count_pieces("PRO HIBI", FRAGMENTS), (0, 0))        # runs of under five are ignored
        self.assertEqual(frag.hits("WARNING WESTERLY", FRAGMENTS), 3 + 4)
        self.assertEqual(frag.hits("", FRAGMENTS), 0)

    def test_lower_case_does_not_count_as_letters(self):
        self.assertEqual(frag.hits("prohibited", FRAGMENTS), 0)

    def test_a_digit_ends_a_run_of_letters(self):
        # The runs are PROH (too short) and BITED (one piece, and a fragment).
        self.assertEqual(frag.count_pieces("PROH1BITED", FRAGMENTS), (1, 1))

    def test_with_the_wildcard_a_tilde_can_be_d_f_g_or_h(self):
        self.assertEqual(frag.count_pieces("~PRO~IBITE~", FRAGMENTS, wildcard=True), (6, 7))
        self.assertEqual(frag.count_pieces("PRO~IBITE~", FRAGMENTS, wildcard=True), (6, 6))
        self.assertEqual(frag.count_pieces("PRO~IBITE~", FRAGMENTS), (1, 1))      # off by default

    def test_a_piece_may_have_at_most_two_tildes(self):
        fragments = {"ABCDE", "ADDDE"}
        self.assertFalse(frag.piece_matches("A~~~E", {"ADDDE", "AFGHE"}, True))   # three tildes
        self.assertTrue(frag.piece_matches("A~D~E", {"AFDGE"}, True))      # two tildes
        self.assertTrue(frag.piece_matches("A~~DE", {"AGHDE"}, True))
        self.assertFalse(frag.piece_matches("A~CDE", fragments, True))     # B is not one of D F G H
        self.assertTrue(frag.piece_matches("A~DDE", fragments, True))      # D is

    def test_each_of_d_f_g_h_can_be_the_wildcard(self):
        for letter in "DFGH":
            with self.subTest(letter=letter):
                self.assertTrue(frag.piece_matches("A~CEI", {"A" + letter + "CEI"}, True))
        self.assertFalse(frag.piece_matches("A~CEI", {"ABCEI", "AECEI"}, True))

    def test_a_tilde_is_never_a_wildcard_unless_asked(self):
        self.assertFalse(frag.piece_matches("A~DDE", {"ADDDE"}, False))


class Learning(unittest.TestCase):
    def learn(self, *items, **kw):
        return frag.learn_words(lines_of(*items), **kw)

    def test_a_word_seen_often_in_good_lines_is_learnt(self):
        words = self.learn(*[("SOUTHWESTERLY GALE", 60)] * 3)
        self.assertEqual(words, {"SOUTHWESTERLY", "GALE"} - {"GALE"})   # GALE has only four letters

    def test_a_word_seen_twice_is_not_learnt(self):
        self.assertEqual(self.learn(*[("WESTERLY", 60)] * 2), set())

    def test_lines_below_the_quality_limit_teach_nothing(self):
        self.assertEqual(self.learn(*[("WESTERLY", 39)] * 5), set())
        self.assertEqual(self.learn(*[("WESTERLY", 40)] * 3), {"WESTERLY"})

    def test_noise_made_of_one_or_two_letters_is_not_a_word(self):
        self.assertEqual(self.learn(*[("KKKKKKK ABABABAB", 90)] * 5), set())

    def test_the_text_is_counted_across_lines_and_runs_are_split_at_unreadable_marks(self):
        words = self.learn(("PRO~IBITED", 60), ("PRO~IBITED", 60), ("XPRO~IBITED", 60))
        self.assertEqual(words, {"IBITED"})


class WordsFile(unittest.TestCase):
    def read(self, text, encoding="utf-8"):
        handle, path = tempfile.mkstemp(suffix=".txt")
        os.close(handle)
        Path(path).write_bytes(text.encode(encoding))
        self.addCleanup(os.remove, path)
        return frag.read_words_file(path)

    def test_words_comments_blank_lines_and_case(self):
        words, skipped = self.read("# my words\n\nwesterly\n  Navigation  # trailing note\n")
        self.assertEqual((words, skipped), ({"WESTERLY", "NAVIGATION"}, 0))

    def test_short_entries_and_entries_that_are_not_letters_are_skipped_and_counted(self):
        words, skipped = self.read("GALE\nEAST-ERLY\nW3STERLY\nHELLO WORLD\nWESTERLY\n")
        self.assertEqual((words, skipped), ({"WESTERLY"}, 4))

    def test_a_byte_order_mark_is_ignored(self):
        self.assertEqual(self.read("﻿WESTERLY\n")[0], {"WESTERLY"})

    def test_a_missing_file_is_an_input_error(self):
        with self.assertRaises(frag.InputError):
            frag.read_words_file(os.path.join(tempfile.gettempdir(), "no-such-words-file.txt"))

    def test_a_file_that_is_not_text_is_an_input_error(self):
        handle, path = tempfile.mkstemp(suffix=".txt")
        os.close(handle)
        Path(path).write_bytes(b"\xff\xfe\x00\x80\x81")
        self.addCleanup(os.remove, path)
        with self.assertRaises(frag.InputError):
            frag.read_words_file(path)


class Improvement(unittest.TestCase):
    def imp(self, text):
        return frag.improvement(text, FRAGMENTS)

    def test_a_word_in_the_wrong_mode_is_found(self):
        stored = flip("PROHIBITED")
        self.assertEqual(self.imp(stored), (6, [(0, len(stored))]))

    def test_a_word_that_is_readable_as_stored_is_not_flagged(self):
        self.assertEqual(self.imp("PROHIBITED"), (0, []))

    def test_only_the_improved_words_of_a_line_are_marked(self):
        stored = "WARNING " + flip("NAVIGATION") + " WESTERLY"
        evidence, spans = self.imp(stored)
        start = len("WARNING ")
        self.assertEqual(spans, [(start, start + len("NAVIGATION"))])
        self.assertEqual(evidence, 6)

    def test_a_word_damaged_by_unreadable_marks_still_counts(self):
        # Flip PROHIBITED, then damage the middle: IBITE is still a whole piece.
        stored = flip("PROHIBITED")[:3] + "~" + flip("PROHIBITED")[4:]
        evidence, spans = self.imp(stored)
        self.assertGreaterEqual(evidence, 1)
        self.assertEqual(spans, [(0, len(stored))])

    def test_short_words_are_ignored(self):
        self.assertEqual(self.imp(flip("WEST")), (0, []))

    def test_noise_without_any_match_gives_nothing(self):
        self.assertEqual(self.imp("QZXJKW ~~~~ 12345 ,-=5"), (0, []))

    def test_a_long_run_of_noise_with_a_few_chance_matches_is_not_enough(self):
        # 40 random-looking characters that flip to letters with one piece
        # (IBITE) among about 30: well under a quarter.
        flipped = "XQZJKWVXQZJKWVXQZJ IBITE XQZJKWVXQZJKWVXQZJ"
        stored = flip(flipped).replace(" ", "")
        self.assertEqual(self.imp(stored), (0, []))

    def test_a_quarter_of_the_pieces_is_enough_and_less_is_not(self):
        fragments = {"ABCEI"}
        # ABCEIKLM has four pieces, one of which matches: exactly a quarter.
        self.assertEqual(frag.improvement(flip("ABCEIKLM"), fragments), (1, [(0, 8)]))
        # ABCEIKLMO has five pieces: one in five is not enough.
        self.assertEqual(frag.improvement(flip("ABCEIKLMO"), fragments), (0, []))

    def test_a_word_that_is_readable_as_stored_is_not_flagged_even_if_it_also_reads_when_flipped(self):
        fragments = {"ABCDE", "VWXYZ"}
        token = "ABCDE" + flip("VWXYZ")        # letters, then symbols that flip to letters
        self.assertEqual(frag.hits(token, fragments), 1)
        self.assertEqual(frag.hits(flip(token), fragments), 1)
        self.assertEqual(frag.improvement(token, fragments), (0, []))


class Finding(unittest.TestCase):
    def setUp(self):
        self.texts = [("XXXXX", 10), (flip("PROHIBITED"), 10), ("XXXXX", 10), (flip("NAVIGATION"), 30),
                      ("YYYYY", 10), ("ZZZZZ", 10), ("QQQQQ", 10), (flip("WARNING"), 10)]
        self.lines = lines_of(*self.texts)

    def indexes(self, **kw):
        return [c.index for c in frag.find_candidates(self.lines, FRAGMENTS, **kw)]

    def test_all_lines_with_improvement_are_found(self):
        self.assertEqual(self.indexes(), [1, 3, 7])

    def test_min_hits_raises_the_bar(self):
        self.assertEqual(self.indexes(min_hits=4), [1, 3])    # WARNING has only 3 pieces
        self.assertEqual(self.indexes(min_hits=7), [])

    def test_quality_limits_apply(self):
        self.assertEqual(self.indexes(min_quality=20), [3])
        self.assertEqual(self.indexes(max_quality=20), [1, 7])

    def test_quality_limits_include_the_value_given(self):
        self.assertEqual(self.indexes(min_quality=30), [3])      # the line with quality exactly 30
        self.assertEqual(self.indexes(min_quality=31), [])
        self.assertEqual(self.indexes(max_quality=10), [1, 7])   # lines with quality exactly 10
        self.assertEqual(self.indexes(max_quality=9), [])

    def test_since_is_included_and_until_is_not(self):
        three = self.lines[3].time
        self.assertEqual(self.indexes(since=three), [3, 7])
        self.assertEqual(self.indexes(until=three), [1])

    def test_the_time_window_applies(self):
        since = self.lines[2].time
        until = self.lines[7].time
        self.assertEqual(self.indexes(since=since, until=until), [3])


class Blocks(unittest.TestCase):
    def cands(self, *indexes):
        return [frag.Candidate(i, 3, []) for i in indexes]

    def test_each_candidate_gets_its_context(self):
        blocks = frag.make_blocks(self.cands(10), 30, 2)
        self.assertEqual([(b.first, b.last) for b in blocks], [(8, 12)])

    def test_candidates_whose_context_touches_share_a_block(self):
        blocks = frag.make_blocks(self.cands(10, 14, 20), 30, 2)
        self.assertEqual([(b.first, b.last, len(b.candidates)) for b in blocks], [(8, 16, 2), (18, 22, 1)])

    def test_blocks_separated_by_one_line_are_kept_apart_and_adjacent_ones_joined(self):
        self.assertEqual(len(frag.make_blocks(self.cands(10, 15), 30, 2)), 1)   # 8..12 and 13..17 are adjacent
        self.assertEqual(len(frag.make_blocks(self.cands(10, 16), 30, 2)), 2)   # 8..12 and 14..18: line 13 is left out

    def test_the_context_stops_at_the_ends_of_the_log(self):
        blocks = frag.make_blocks(self.cands(0, 29), 30, 2)
        self.assertEqual([(b.first, b.last) for b in blocks], [(0, 2), (27, 29)])

    def test_no_context(self):
        blocks = frag.make_blocks(self.cands(5, 6), 30, 0)
        self.assertEqual([(b.first, b.last) for b in blocks], [(5, 6)])

    def test_nothing_gives_no_blocks(self):
        self.assertEqual(frag.make_blocks([], 30, 2), [])


class Display(unittest.TestCase):
    def test_control_characters_are_shown_as_hash_and_the_length_is_kept(self):
        self.assertEqual(frag.show("A\x07B\r\nC\x7f"), "A#B  C#")
        self.assertEqual(frag.show("\x00\x1f\x20"), "## ")      # the last control character, then the space

    def test_a_block_shows_the_stored_text_the_other_reading_and_the_carets(self):
        stored = "AB " + flip("NAVIGATION") + " CD"
        lines = lines_of("first", stored, "last")
        evidence, spans = frag.improvement(stored, FRAGMENTS)
        block = frag.Block(0, 2, [frag.Candidate(1, evidence, spans)])
        out = frag.render_block(block, lines)
        self.assertEqual(out[0], "=== 2026-11-07 10:00:00 to 10:00:06   1 candidate   best 6")
        self.assertTrue(out[1].endswith("first") and out[1].startswith("  1  10:00:00  q=10   "))
        self.assertTrue(out[2].startswith("> 2  10:00:03  q=10   ") and out[2].endswith(frag.show(stored)))
        prefix = len(out[2]) - len(stored)
        self.assertEqual(out[3], " " * prefix + "-? NAVI~ATION :~")     # the whole line, flipped
        self.assertEqual(out[4], " " * prefix + " " * 3 + "^" * len("NAVIGATION"))
        self.assertTrue(out[5].startswith("  3  10:00:06"))
        self.assertEqual(len(out), 6)

    def test_the_bell_is_shown_as_hash_in_the_stored_text(self):
        stored = flip("NAVIGATION")
        stored = stored[:3] + "\x07" + stored[4:]
        lines = lines_of(stored)
        block = frag.Block(0, 0, [frag.Candidate(0, 3, [(0, len(stored))])])
        self.assertIn("#", frag.render_block(block, lines)[1])
        self.assertNotIn("\x07", "".join(frag.render_block(block, lines)))

    def test_ids_are_aligned_when_their_widths_differ(self):
        lines = lines_of(*["x"] * 12)
        block = frag.Block(8, 11, [frag.Candidate(9, 3, [])])
        out = frag.render_block(block, lines)
        self.assertEqual(out[1].index("q="), out[2].index("q="))     # a context row and the marked row line up
        self.assertEqual(out[1][:4], "   9")                        # ids are right-aligned to the widest (two digits)
        self.assertTrue(out[2].startswith(">  9  ") or out[2].startswith("> 10  "))


class WholeRun(unittest.TestCase):
    def setUp(self):
        quiet_good = [("WESTERLY WARNING NAVIGATION PROHIBITED", 80)] * 4
        items = quiet_good + [("noise", 5), (flip("PROHIBITED") + " " + flip("NAVIGATION"), 12), ("more noise", 5),
                              ("x", 5), ("y", 5), ("z", 5), ("w", 5), (flip("WESTERLY"), 9)]
        self.path = make_db(rows(*items))
        self.addCleanup(os.remove, self.path)

    def test_the_output_counts_and_lists_candidates(self):
        out = frag.build_output(self.path)
        self.assertEqual(out[0], "NavWhisper fragment finder")
        self.assertTrue(any(row.startswith("lines scanned  12 of 12") for row in out))
        self.assertTrue(any(row.startswith("candidates     2 lines in 2 blocks") for row in out))
        self.assertEqual(sum(1 for row in out if row.startswith(">")), 2)

    def test_sorting_by_hits_puts_the_best_block_first(self):
        by_time = [r for r in frag.build_output(self.path) if r.startswith("===")]
        by_hits = [r for r in frag.build_output(self.path, sort="hits") if r.startswith("===")]
        self.assertTrue(by_time[0].endswith("best 12"))     # the line with two improved words
        self.assertTrue(by_hits[0].endswith("best 12"))
        self.assertEqual(sorted(by_time), sorted(by_hits))

    def test_words_are_learnt_from_the_whole_log_even_when_a_window_is_given(self):
        since = datetime(2026, 11, 7, 10, 0, 12)     # after the four good lines, which teach the words
        out = frag.build_output(self.path, since=since)
        self.assertTrue(any(row.startswith("candidates     2 lines") for row in out))
        self.assertTrue(any(row.startswith("lines scanned  8 of 12") for row in out))

    def test_your_own_words_make_new_candidates(self):
        handle, words = tempfile.mkstemp(suffix=".txt")
        os.close(handle)
        Path(words).write_text("SOUTHEASTERLY\n", encoding="utf-8")
        self.addCleanup(os.remove, words)
        path = make_db(rows(("noise", 5), (flip("SOUTHEASTERLY"), 5), ("noise", 5)))
        self.addCleanup(os.remove, path)
        none = frag.build_output(path)
        some = frag.build_output(path, words_path=words)
        self.assertTrue(any(r.startswith("candidates     0 lines") for r in none))
        self.assertTrue(any(r.startswith("candidates     1 lines") for r in some))
        self.assertTrue(any("1 words from" in r for r in some))

    def test_the_database_is_not_changed(self):
        digest = lambda: hashlib.sha256(Path(self.path).read_bytes()).hexdigest()
        before = digest()
        frag.build_output(self.path)
        run_main(self.path)
        self.assertEqual(digest(), before)


class CommandLine(unittest.TestCase):
    def setUp(self):
        items = [("WESTERLY WARNING", 80)] * 3 + [(flip("WESTERLY"), 9), ("n", 5)]
        self.path = make_db(rows(*items))
        self.addCleanup(os.remove, self.path)

    def test_prints_to_the_screen(self):
        code, out, err = run_main(self.path)
        self.assertEqual((code, err), (0, ""))
        self.assertIn("candidates     1 lines in 1 blocks", out)
        self.assertTrue(out.endswith("\n"))

    def test_writes_to_a_file(self):
        handle, target = tempfile.mkstemp(suffix=".txt")
        os.close(handle)
        self.addCleanup(os.remove, target)
        code, out, err = run_main(self.path, "--out", target)
        self.assertEqual((code, out, err), (0, "", ""))
        self.assertIn("candidates     1 lines", Path(target).read_text(encoding="utf-8"))

    def test_an_existing_output_file_is_replaced_not_added_to(self):
        handle, target = tempfile.mkstemp(suffix=".txt")
        os.close(handle)
        self.addCleanup(os.remove, target)
        run_main(self.path, "--out", target)
        first = Path(target).read_text(encoding="utf-8")
        run_main(self.path, "--out", target)
        self.assertEqual(Path(target).read_text(encoding="utf-8"), first)

    def test_options_are_passed_on(self):
        code, out, _ = run_main(self.path, "--min-hits", "99")
        self.assertIn("candidates     0 lines", out)
        code, out, _ = run_main(self.path, "--context", "0")
        self.assertEqual(code, 0)
        self.assertEqual(sum(1 for row in out.splitlines() if row.startswith("  ") and "q=" in row), 0)   # no context rows
        self.assertEqual(sum(1 for row in out.splitlines() if row.startswith("> ")), 1)               # but the candidate
        code, out, _ = run_main(self.path, "--min-quality", "50")
        self.assertIn("candidates     0 lines", out)

    def test_a_missing_database_is_an_error(self):
        code, out, err = run_main(os.path.join(tempfile.gettempdir(), "no-such-navtex.db"))
        self.assertEqual((code, out), (1, ""))
        self.assertTrue(err)

    def test_a_missing_words_file_is_an_error(self):
        code, out, err = run_main(self.path, "--words", os.path.join(tempfile.gettempdir(), "no-such-words.txt"))
        self.assertEqual((code, out), (1, ""))
        self.assertIn("no-such-words.txt", err)

    def test_bad_numbers_are_a_usage_error(self):
        for args in (["--min-hits", "0"], ["--context", "-1"], ["--sort", "random"], ["--since", "yesterday"]):
            with self.subTest(args=args):
                self.assertEqual(run_main(self.path, *args)[0], 2)

    def test_an_unwritable_output_file_is_an_error(self):
        code, out, err = run_main(self.path, "--out", os.path.join(tempfile.gettempdir(), "no-such-folder-xyz", "f.txt"))
        self.assertEqual(code, 1)
        self.assertTrue(err)


if __name__ == "__main__":
    unittest.main()
