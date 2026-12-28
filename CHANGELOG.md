# NavWhisper changelog

Each new feature raises the middle number (1.2.0, 1.3.0, ...). A fix with no
new feature raises the last one (1.3.1). The version is shown by `--version`,
on the first line the program prints, in the text-log header, and in the
`program_version` column of the database's `run_info` table.

## 1.3.0 - signal quality gate

- New `min_quality` and `min_quality_hold` settings, and `--min-quality N[:M]`.
  Nothing is printed or logged until the signal quality reading reaches
  `min_quality` (default 12), and printing stops again when it falls below
  `min_quality_hold` (default 8). On the 8 test recordings this removes about
  1,100 characters of stray junk and about 0.3% of the readable text. Set
  `min_quality = 0` (or `--min-quality 0`) to print everything.
- The version number is now shown: `--version`, the first line of the console
  output, and a `# Program:` line in the text-log header.
- This changelog.

## 1.2.0 - idle test

- New `idle_test` setting (default true), with `--idle-test` and
  `--no-idle-test`. A pair of received characters that the soft values explain
  better as an idle (phasing) signal than as any real character now prints
  nothing. Before, a noisy idle pair printed a stray `W`, `A` or `~`, in
  words, and before and after messages. About 3% of the characters in the 8
  test recordings were such strays.
- `idle_test = false` gives the older rule, which the Python parity tests use.

## 1.1.0 - starting point

- The Rust-only decoder as it was when version numbering began: soft-lock
  decoder, console, text log and SQLite log, `strict_cr_lf`, band-pass filter.
