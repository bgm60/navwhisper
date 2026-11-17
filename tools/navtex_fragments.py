#!/usr/bin/env python3
# NAVTEX Decoder
# Copyright (C) 2026 Brian Martlew
# SPDX-License-Identifier: GPL-3.0-or-later

"""
Finding readable fragments that a lost shift code has hidden
============================================================

When the decoder misses a LTRS or FIGS shift code, the text that follows is
printed in the wrong mode, and a perfectly good word comes out as symbols:

    stored text:     ~049~8?853~ 59 ,-=589,
    other reading:   ~PRO~IBITE~ TO NAVTION

This script reads the `navtex_log` table of a database and lists the lines in
which the other reading (see navtex_shift.py) contains recognisable word
fragments that the stored text does not. Each is shown with its neighbouring
lines, so that you can judge it at a glance. It never changes the database.

How a fragment is recognised: the script learns words from the log itself
(letter runs of five or more that occur at least three times in lines of
quality 40 or better), and you can add your own in a words file. A reading
"has a fragment" when five consecutive letters of it are found inside one of
those words. So a corrupted or incomplete word still counts, as long as five
letters in a row are right.

Usage:

    python tools/navtex_fragments.py 490kHz.db
    python tools/navtex_fragments.py 490kHz.db --since 2026-11-07 --out found.txt
    python tools/navtex_fragments.py 490kHz.db --words my_words.txt --min-hits 3

    --since T, --until T   only look at lines from T (inclusive) to T
                           (exclusive); T is a UTC time such as 2026-11-07 or
                           "2026-11-07 06:30". The words are still learnt from
                           the whole log.
    --words FILE           your own words (see navtex_words.example.txt)
    --min-hits N           how many five-letter matches a line needs (default
                           2; 1 finds more, with more false alarms)
    --context N            neighbouring lines to show on each side (default 2)
    --min-quality Q        only lines with quality Q or more
    --max-quality Q        only lines with quality Q or less
    --sort time|hits       blocks in time order (default), or best first
    --out FILE             write the result to FILE instead of the screen

In the result, ">" marks a line where the other reading looks better. The line
under it is that other reading, and ^ marks the words that improved. A "#"
stands for the bell character.
"""

import argparse
import itertools
import re
import sqlite3
import sys
from dataclasses import dataclass

import navtex_report as report
from navtex_shift import flip

WINDOW = 5                 # letters in a row that must match
TRAIN_QUALITY = 40         # lines at least this good teach the script words
TRAIN_COUNT = 3            # a word must be seen this often to be learnt
DEFAULT_MIN_HITS = 2
MIN_DENSITY = 0.25         # a word must match in at least this share of its pieces
DEFAULT_CONTEXT = 2

LETTER_RUN = re.compile(r"[A-Z]{%d,}" % WINDOW)
WILD_RUN = re.compile(r"[A-Z~]{%d,}" % WINDOW)
NO_FIGURE = "DFGH"         # the letters that the other reading shows as ~
TOKEN = re.compile(r"\S+")


class InputError(Exception):
    """A file the user gave could not be used."""


# ---------------------------------------------------------------------------
# Words and fragments
# ---------------------------------------------------------------------------

def windows(word):
    """The five-letter pieces of a word."""
    return {word[i:i + WINDOW] for i in range(len(word) - WINDOW + 1)}


def learn_words(lines, min_quality=TRAIN_QUALITY, min_count=TRAIN_COUNT):
    """The letter runs (five or more) that occur often in good lines. A run of
    only one or two different letters (noise such as KKKKK) is not a word."""
    counts = {}
    for line in lines:
        if line.quality >= min_quality:
            for run in LETTER_RUN.findall(line.text):
                counts[run] = counts.get(run, 0) + 1
    return {run for run, n in counts.items() if n >= min_count and len(set(run)) >= 3}


def read_words_file(path):
    """(words, skipped): the words in the file, upper-cased. One per line; blank
    lines and lines starting with # are ignored, and so is anything after a #.
    Entries that are too short or are not just letters are skipped, and
    counted."""
    try:
        with open(path, encoding="utf-8-sig") as handle:
            raw = handle.read().splitlines()
    except (OSError, UnicodeDecodeError) as error:
        raise InputError(f"{path}: {error}") from error
    words, skipped = set(), 0
    for entry in raw:
        entry = entry.split("#", 1)[0].strip().upper()
        if not entry:
            continue
        if len(entry) >= WINDOW and entry.isascii() and entry.isalpha():
            words.add(entry)
        else:
            skipped += 1
    return words, skipped


def fragments_of(words):
    found = set()
    for word in words:
        found |= windows(word)
    return found


# ---------------------------------------------------------------------------
# Looking for improvement
# ---------------------------------------------------------------------------

def piece_matches(piece, fragments, wildcard):
    """Is the five-letter piece a fragment? With `wildcard`, each ~ in it may
    be any of D, F, G, H (the letters that have no figure, which the other
    reading shows as ~), but a piece may have at most two ~, so at least three
    real letters."""
    if "~" not in piece:
        return piece in fragments
    if not wildcard or piece.count("~") > 2:
        return False
    options = [NO_FIGURE if c == "~" else c for c in piece]
    return any("".join(filling) in fragments for filling in itertools.product(*options))


def count_pieces(text, fragments, wildcard=False):
    """(matches, pieces): how many of the five-letter pieces of the letter runs
    in `text` are fragments, and how many pieces there are. Without
    `wildcard` a ~ ends a run of letters; with it, a ~ stays in the run and
    can stand for D, F, G or H."""
    matches = pieces = 0
    for run in (WILD_RUN if wildcard else LETTER_RUN).findall(text):
        for start in range(len(run) - WINDOW + 1):
            pieces += 1
            matches += piece_matches(run[start:start + WINDOW], fragments, wildcard)
    return matches, pieces


def hits(text, fragments, wildcard=False):
    """How many five-letter pieces of the letter runs in `text` are fragments."""
    return count_pieces(text, fragments, wildcard)[0]


@dataclass
class Candidate:
    index: int            # position in the list of lines
    evidence: int         # five-letter matches gained by flipping
    spans: list           # (start, end) of each improved word in the line


def improvement(text, fragments):
    """(evidence, spans): the words of `text` that
    have no fragment as stored but do when flipped. Matches must be a fair
    share (MIN_DENSITY) of the word's pieces, because a long run of random
    letters will contain a few matches by chance."""
    evidence, spans = 0, []
    for match in TOKEN.finditer(text):
        token = match.group()
        if hits(token, fragments) > 0:
            continue
        gained, pieces = count_pieces(flip(token), fragments, wildcard=True)
        if gained > 0 and gained >= MIN_DENSITY * pieces:
            evidence += gained
            spans.append((match.start(), match.end()))
    return evidence, spans


def find_candidates(lines, fragments, min_hits=DEFAULT_MIN_HITS, since=None, until=None,
                    min_quality=None, max_quality=None):
    found = []
    for index, line in enumerate(lines):
        if since is not None and line.time < since:
            continue
        if until is not None and line.time >= until:
            continue
        if min_quality is not None and line.quality < min_quality:
            continue
        if max_quality is not None and line.quality > max_quality:
            continue
        evidence, spans = improvement(line.text, fragments)
        if evidence >= min_hits:
            found.append(Candidate(index, evidence, spans))
    return found


# ---------------------------------------------------------------------------
# Blocks and output
# ---------------------------------------------------------------------------

@dataclass
class Block:
    first: int            # first line shown
    last: int             # last line shown
    candidates: list

    @property
    def best(self):
        return max(c.evidence for c in self.candidates)


def make_blocks(candidates, line_count, context):
    """Groups candidates whose neighbouring lines touch or overlap."""
    blocks = []
    for candidate in candidates:
        first = max(0, candidate.index - context)
        last = min(line_count - 1, candidate.index + context)
        if blocks and first <= blocks[-1].last + 1:
            blocks[-1].last = max(blocks[-1].last, last)
            blocks[-1].candidates.append(candidate)
        else:
            blocks.append(Block(first, last, [candidate]))
    return blocks


def show(text):
    """Text that is safe to print and keeps its length: the bell and other
    control characters become #, and a stray CR or LF a space."""
    return "".join(" " if c in "\r\n" else "#" if (ord(c) < 32 or ord(c) == 127) else c for c in text)


def render_block(block, lines):
    width = max(len(str(lines[i].id)) for i in range(block.first, block.last + 1))
    marked = {c.index: c for c in block.candidates}
    first, last = lines[block.first], lines[block.last]
    count = len(block.candidates)
    out = [f"=== {first.time:%Y-%m-%d %H:%M:%S} to {last.time:%H:%M:%S}   "
           f"{count} {'candidate' if count == 1 else 'candidates'}   best {block.best}"]
    for i in range(block.first, block.last + 1):
        line = lines[i]
        prefix = f"{'>' if i in marked else ' '} {line.id:>{width}}  {line.time:%H:%M:%S}  q={line.quality:<3}  "
        out.append(prefix + show(line.text))
        if i in marked:
            pad = " " * len(prefix)
            out.append(pad + show(flip(line.text)))
            carets = [" "] * len(line.text)
            for start, end in marked[i].spans:
                carets[start:end] = "^" * (end - start)
            out.append(pad + "".join(carets).rstrip())
    return out


def build_output(path, words_path=None, since=None, until=None, min_hits=DEFAULT_MIN_HITS,
                 context=DEFAULT_CONTEXT, min_quality=None, max_quality=None, sort="time"):
    """The whole result as a list of lines of text."""
    lines = list(report.read_lines(path))
    learnt = learn_words(lines)
    own, skipped = (read_words_file(words_path) if words_path else (set(), 0))
    fragments = fragments_of(learnt | own)
    candidates = find_candidates(lines, fragments, min_hits, since, until, min_quality, max_quality)
    blocks = make_blocks(candidates, len(lines), context)
    if sort == "hits":
        blocks.sort(key=lambda b: (-b.best, b.first))
    scanned = sum(1 for line in lines
                  if (since is None or line.time >= since) and (until is None or line.time < until))
    own_text = f"{len(own)} words from {words_path}" if words_path else "no words file"
    if skipped:
        own_text += f" ({skipped} entries skipped: under {WINDOW} letters, or not only letters)"
    out = [
        "NavWhisper fragment finder",
        f"database       {path}",
        f"lines scanned  {scanned} of {len(lines)}",
        f"words learnt   {len(learnt)} from the log (quality {TRAIN_QUALITY}+, seen {TRAIN_COUNT}+ times); {own_text}",
        f"candidates     {len(candidates)} lines in {len(blocks)} blocks (min hits {min_hits}, sorted by {sort})",
        "",
        '">" = the other reading looks better; the line under it is that reading, ^ marks the improved words.',
        "",
    ]
    for block in blocks:
        out.extend(render_block(block, lines))
        out.append("")
    return out


def main(argv=None):
    parser = argparse.ArgumentParser(description="List lines whose other shift reading contains readable fragments.")
    parser.add_argument("database")
    parser.add_argument("--since", type=report.parse_time)
    parser.add_argument("--until", type=report.parse_time)
    parser.add_argument("--words", metavar="FILE")
    parser.add_argument("--min-hits", type=int, default=DEFAULT_MIN_HITS, metavar="N")
    parser.add_argument("--context", type=int, default=DEFAULT_CONTEXT, metavar="N")
    parser.add_argument("--min-quality", type=int, metavar="Q")
    parser.add_argument("--max-quality", type=int, metavar="Q")
    parser.add_argument("--sort", choices=("time", "hits"), default="time")
    parser.add_argument("--out", metavar="FILE")
    try:
        args = parser.parse_args(argv)
    except SystemExit as exit:
        return exit.code if isinstance(exit.code, int) else 2
    if args.min_hits < 1 or args.context < 0:
        print("--min-hits must be at least 1 and --context at least 0", file=sys.stderr)
        return 2
    try:
        out = build_output(args.database, args.words, args.since, args.until, args.min_hits,
                           args.context, args.min_quality, args.max_quality, args.sort)
    except InputError as error:
        print(error, file=sys.stderr)
        return 1
    except (sqlite3.Error, OSError) as error:
        print(f"{args.database}: {error}", file=sys.stderr)
        return 1
    text = "\n".join(out) + "\n"
    if args.out:
        try:
            with open(args.out, "w", encoding="utf-8", newline="\n") as handle:
                handle.write(text)
        except OSError as error:
            print(f"{args.out}: {error}", file=sys.stderr)
            return 1
    else:
        sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
