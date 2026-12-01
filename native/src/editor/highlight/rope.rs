//! Rope-backed line access for incremental highlighting without whole-document String copies.

use std::borrow::Cow;

use ropey::{Rope, RopeSlice};

/// Abstract line sequence over either a `&[&str]` or a `&ropey::Rope` so
/// incremental highlighting runs the exact same algorithm for both.
pub(super) trait LineInput {
    fn len(&self) -> usize;
    fn line_eq(&self, idx: usize, expected: &str) -> bool;
    fn line_cow(&self, idx: usize) -> Cow<'_, str>;
}

pub(super) struct SliceLines<'a>(pub(super) &'a [&'a str]);

impl LineInput for SliceLines<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn line_eq(&self, idx: usize, expected: &str) -> bool {
        self.0[idx] == expected
    }

    fn line_cow(&self, idx: usize) -> Cow<'_, str> {
        Cow::Borrowed(self.0[idx])
    }
}

pub(super) struct RopeLines<'a>(pub(super) &'a Rope);

impl LineInput for RopeLines<'_> {
    fn len(&self) -> usize {
        self.0.len_lines()
    }

    fn line_eq(&self, idx: usize, expected: &str) -> bool {
        slice_eq_str(line_without_lf(self.0, idx), expected)
    }

    fn line_cow(&self, idx: usize) -> Cow<'_, str> {
        let slice = line_without_lf(self.0, idx);
        match slice.as_str() {
            Some(s) => Cow::Borrowed(s),
            None => Cow::Owned(slice.to_string()),
        }
    }
}

/// True when `rope` contains any line break character that `ropey::Rope` splits
/// on but `str::split('\n')` does not: bare `\r` (not immediately followed by
/// `\n`), VT (`\u{000B}`), FF (`\u{000C}`), NEL (`\u{0085}`), LS (`\u{2028}`),
/// or PS (`\u{2029}`). Handles `\r\n` split across chunk boundaries.
pub(super) fn has_exotic_line_breaks(rope: &Rope) -> bool {
    let mut prev_cr = false;
    for chunk in rope.chunks() {
        let bytes = chunk.as_bytes();
        if bytes.is_empty() {
            continue;
        }
        let mut i = 0;
        if prev_cr {
            if bytes[0] != b'\n' {
                return true;
            }
            prev_cr = false;
            i = 1;
        }
        while i < bytes.len() {
            match bytes[i] {
                b'\r' => {
                    if i + 1 < bytes.len() {
                        if bytes[i + 1] != b'\n' {
                            return true;
                        }
                        i += 2;
                        continue;
                    }
                    prev_cr = true;
                }
                0x0B | 0x0C => return true,
                0xC2 if bytes.get(i + 1) == Some(&0x85) => return true,
                0xE2 if bytes.get(i + 1) == Some(&0x80)
                    && matches!(bytes.get(i + 2), Some(&0xA8 | &0xA9)) =>
                {
                    return true;
                }
                _ => {}
            }
            i += 1;
        }
    }
    prev_cr
}

fn line_without_lf(rope: &Rope, idx: usize) -> RopeSlice<'_> {
    let line = rope.line(idx);
    let len = line.len_bytes();
    if len > 0 && line.byte(len - 1) == b'\n' {
        line.byte_slice(..len - 1)
    } else {
        line
    }
}

fn slice_eq_str(slice: RopeSlice<'_>, expected: &str) -> bool {
    if let Some(s) = slice.as_str() {
        return s == expected;
    }
    if slice.len_bytes() != expected.len() {
        return false;
    }
    let mut rest = expected.as_bytes();
    for chunk in slice.chunks() {
        let cb = chunk.as_bytes();
        if !rest.starts_with(cb) {
            return false;
        }
        rest = &rest[cb.len()..];
    }
    rest.is_empty()
}
