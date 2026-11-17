# NAVTEX Decoder
# Copyright (C) 2026 Brian Martlew
# SPDX-License-Identifier: GPL-3.0-or-later

"""
Tests for navtex_shift.py. Run from anywhere:

    python tools/test_navtex_shift.py

They need nothing else. Two of them compare the tables with the decoder's
navwhisper-core/src/charset.rs and with navtex_report.py, and are skipped if
those files are not next to the tools folder.
"""

import random
import re
import subprocess
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import navtex_shift as shift  # noqa: E402

TOOLS = Path(__file__).resolve().parent
LETTERS = "ABCDEFGHIJKLMNOPQRSTUVWXYZ"


class Tables(unittest.TestCase):
    def test_the_figure_table_agrees_with_the_decoders_charset(self):
        source = TOOLS.parent / "navwhisper-core" / "src" / "charset.rs"
        if not source.exists():
            self.skipTest("navwhisper-core/src/charset.rs is not next to the tools folder")
        text = source.read_text(encoding="utf-8")
        rows = re.findall(r"\(0b[01]+, '(.)', (None|Some\('(?:\\x07|\\'|.)'\))\)", text)
        self.assertEqual(len(rows), 26)
        with_figure = {}
        without_figure = ""
        for letter, figure in rows:
            if figure == "None":
                without_figure += letter
            else:
                glyph = re.fullmatch(r"Some\('(\\x07|\\'|.)'\)", figure).group(1)
                with_figure[letter] = "\x07" if glyph == "\\x07" else glyph.replace("\\'", "'")
        self.assertEqual(with_figure, shift.FIGURE_OF_LETTER)
        self.assertEqual(without_figure, shift.NO_FIGURE)

    def test_the_figure_table_agrees_with_the_report_script(self):
        try:
            import navtex_report as report
        except ImportError:
            self.skipTest("navtex_report.py is not next to this file")
        self.assertEqual(shift.FIGURE_OF_LETTER, report.FIGURE_OF_LETTER)

    def test_every_letter_is_in_exactly_one_group(self):
        self.assertEqual(sorted(list(shift.FIGURE_OF_LETTER) + list(shift.NO_FIGURE)), sorted(LETTERS))
        self.assertEqual(len(shift.FIGURE_OF_LETTER), 22)

    def test_no_two_letters_share_a_figure(self):
        self.assertEqual(len(shift.LETTER_OF_FIGURE), 22)


class FlipOneCharacter(unittest.TestCase):
    def test_a_letter_with_a_figure_becomes_the_figure_and_back(self):
        for letter, figure in shift.FIGURE_OF_LETTER.items():
            with self.subTest(letter=letter):
                self.assertEqual(shift.flip_char(letter), figure)
                self.assertEqual(shift.flip_char(figure), letter)

    def test_the_four_letters_without_a_figure_become_the_unknown_mark(self):
        for letter in "DFGH":
            with self.subTest(letter=letter):
                self.assertEqual(shift.flip_char(letter), "~")

    def test_the_unknown_mark_and_the_disagreement_mark_stay(self):
        self.assertEqual(shift.flip_char("~"), "~")
        self.assertEqual(shift.flip_char("!"), "!")

    def test_characters_with_the_same_meaning_in_both_modes_stay(self):
        for c in " \r\n":
            with self.subTest(c=repr(c)):
                self.assertEqual(shift.flip_char(c), c)

    def test_characters_the_decoder_never_prints_for_a_code_stay(self):
        for c in "abcz#$\"%*<>;@[]\t":
            with self.subTest(c=repr(c)):
                self.assertEqual(shift.flip_char(c), c)

    def test_the_digit_keys(self):
        self.assertEqual(shift.flip("QWERTYUIOP"), "1234567890")
        self.assertEqual(shift.flip("1234567890"), "QWERTYUIOP")


class FlipText(unittest.TestCase):
    def test_real_examples_from_the_logs(self):
        # Lost LTRS: "UTC NOV" arrived while the decoder was in figures mode.
        self.assertEqual(shift.flip("75: ,9="), "UTC NOV")
        self.assertEqual(shift.flip("121340  75: ,9= 24"), "QWQERP  UTC NOV WR")
        # Lost FIGS: the six digits of a time arrived as letters.
        self.assertEqual(shift.flip("QWQERP UTC"), "121340 75:")
        # The two message markers.
        self.assertEqual(shift.flip("ZCZC"), "+:+:")
        self.assertEqual(shift.flip("+:+:"), "ZCZC")
        self.assertEqual(shift.flip("NNNN"), ",,,,")
        self.assertEqual(shift.flip(",,,,"), "NNNN")

    def test_a_word_with_a_letter_that_has_no_figure_keeps_an_unknown_mark(self):
        self.assertEqual(shift.flip("GALE"), "~-)3")
        self.assertEqual(shift.flip("~-)3"), "~ALE")   # the G cannot come back

    def test_the_length_never_changes(self):
        rng = random.Random(1)
        pool = LETTERS + "0123456789-?:(),.'=/+~! \r\n\x07"
        for _ in range(200):
            text = "".join(rng.choice(pool) for _ in range(rng.randint(0, 60)))
            self.assertEqual(len(shift.flip(text)), len(text))

    def test_flipping_twice_restores_text_that_has_no_lost_information(self):
        rng = random.Random(2)
        pool = "ABCEIJKLMNOPQRSTUVWXYZ" + "0123456789-?:(),.'=/+ \r\n\x07"
        pool = [c for c in pool if c in shift.FIGURE_OF_LETTER or c in shift.LETTER_OF_FIGURE or c in " \r\n"]
        for _ in range(200):
            text = "".join(rng.choice(pool) for _ in range(rng.randint(0, 60)))
            self.assertEqual(shift.flip(shift.flip(text)), text)

    def test_flipping_twice_loses_only_d_f_g_h(self):
        self.assertEqual(shift.flip(shift.flip("DEFG HI")), "~E~~ ~I")

    def test_an_empty_string(self):
        self.assertEqual(shift.flip(""), "")


class CommandLine(unittest.TestCase):
    def run_script(self, *args):
        return subprocess.run([sys.executable, str(TOOLS / "navtex_shift.py"), *args],
                              capture_output=True, text=True)

    def test_prints_the_other_reading(self):
        done = self.run_script("75: ,9=")
        self.assertEqual((done.returncode, done.stdout), (0, "UTC NOV\n"))

    def test_no_text_gives_a_usage_message_and_an_error(self):
        done = self.run_script()
        self.assertEqual(done.returncode, 2)
        self.assertIn("usage", done.stderr)


if __name__ == "__main__":
    unittest.main()
