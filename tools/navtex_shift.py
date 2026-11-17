#!/usr/bin/env python3
# NAVTEX Decoder
# Copyright (C) 2026 Brian Martlew
# SPDX-License-Identifier: GPL-3.0-or-later

"""
The other shift reading of decoded NAVTEX text
==============================================

Most NAVTEX character codes mean one thing in LETTERS mode and another in
FIGURES mode. The decoder keeps track of the mode from the LTRS and
FIGS shift codes. If one of those shift codes is lost to noise (or a false one
appears), everything up to the next shift is printed in the wrong mode:

    sent:   UTC NOV     decoder in figures mode prints:   75: ,9=
    sent:   121340      decoder in letters mode prints:   QWQERP

Each printed character comes from exactly one code, so the text can be read
again as if the decoder had been in the other mode. This module does only
that: `flip_char()` and `flip()`. It does not decide when to use them.

What cannot be recovered:

  * D, F, G and H have no figure, so the decoder prints "~" for them when it
    is in figures mode. Flipping a "D" therefore gives "~", and flipping "~"
    gives "~" (it may be one of D F G H, or noise).
  * "!" (two copies that disagree) and any other character the decoder never
    prints are left alone.

Space, carriage return and line feed mean the same in both modes and are never
changed.

Usage (to try it out):

    python tools/navtex_shift.py "75: ,9="          prints:  UTC NOV
"""

import sys

# What each letter prints as in figures mode (the decoder's charset.rs; D, F, G
# and H have no figure). The same table as in navtex_report.py: a test checks
# that both agree with charset.rs.
FIGURE_OF_LETTER = {
    "A": "-", "B": "?", "C": ":", "E": "3", "I": "8", "J": "\x07", "K": "(",
    "L": ")", "M": ".", "N": ",", "O": "9", "P": "0", "Q": "1", "R": "4",
    "S": "'", "T": "5", "U": "7", "V": "=", "W": "2", "X": "/", "Y": "6",
    "Z": "+",
}
LETTER_OF_FIGURE = {figure: letter for letter, figure in FIGURE_OF_LETTER.items()}
NO_FIGURE = "DFGH"
UNKNOWN = "~"


def flip_char(c):
    """The character the decoder would have printed for the same code in the
    other shift mode. Characters that are the same in both modes, or that the
    decoder never prints for a traffic code, come back unchanged."""
    if c in FIGURE_OF_LETTER:
        return FIGURE_OF_LETTER[c]
    if c in LETTER_OF_FIGURE:
        return LETTER_OF_FIGURE[c]
    if c in NO_FIGURE:
        return UNKNOWN
    return c


def flip(text):
    """`flip_char` applied to every character. The length does not change."""
    return "".join(flip_char(c) for c in text)


def main(argv):
    if len(argv) != 2:
        print('usage: python tools/navtex_shift.py "TEXT"', file=sys.stderr)
        return 2
    print(flip(argv[1]))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
