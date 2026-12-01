//! Pure text search over cached `PdfPageText` pages (plain substring and regex).

use super::super::*;

/// Search one cached page for `query` (or `re` when regex mode is enabled).
pub(super) fn search_cached_page(
    page: &PdfPageText,
    query: &str,
    re: Option<&regex::Regex>,
    match_case: bool,
) -> Vec<PdfSearchMatch> {
    let raw_matches = match re {
        Some(re) => regex_cached_matches(page, re),
        None => plain_cached_matches(page, query, match_case),
    };
    let mut out = Vec::new();
    for (orig_start, match_len, rects) in raw_matches {
        if rects.is_empty() {
            continue;
        }
        let start = orig_start.saturating_sub(48);
        let end = start + match_len + 96;
        let context = page
            .text_range(start, end)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        out.push(PdfSearchMatch {
            page_index: page.page_index,
            context,
            rects,
        });
    }
    out
}

fn regex_cached_matches(
    page: &PdfPageText,
    re: &regex::Regex,
) -> Vec<(usize, usize, Vec<PdfRect>)> {
    // Matches come in order: count chars from the previous match, not from
    // the start of the page each time.
    let mut counted = (0usize, 0usize); // (byte offset, chars before it)
    re.find_iter(&page.text)
        .filter_map(|found| {
            counted.1 += page.text[counted.0..found.start()].chars().count();
            counted.0 = found.start();
            let match_char_idx = counted.1;
            let match_char_count = found.as_str().chars().count();
            if match_char_idx >= page.chars.len() || match_char_count == 0 {
                return None;
            }
            let end_idx = (match_char_idx + match_char_count).min(page.chars.len());
            let rects = merge_char_rects(&page.chars[match_char_idx..end_idx]);
            Some((match_char_idx, match_char_count, rects))
        })
        .collect()
}

fn plain_cached_matches(
    page: &PdfPageText,
    query: &str,
    match_case: bool,
) -> Vec<(usize, usize, Vec<PdfRect>)> {
    let needle = normalize_query(query, match_case);
    if needle.is_empty() || page.chars.is_empty() {
        return Vec::new();
    }

    let mut hay = Vec::with_capacity(page.chars.len());
    let mut hay_to_orig = Vec::with_capacity(page.chars.len());
    for (orig_idx, ch) in page.text.chars().enumerate() {
        if ch.is_whitespace() {
            if hay.last() != Some(&' ') {
                hay.push(' ');
                hay_to_orig.push(orig_idx);
            }
        } else if !match_case {
            for lc in ch.to_lowercase() {
                hay.push(lc);
                hay_to_orig.push(orig_idx);
            }
        } else {
            hay.push(ch);
            hay_to_orig.push(orig_idx);
        }
    }

    if needle.len() > hay.len() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let n = needle.len();
    let mut i = 0usize;
    while i + n <= hay.len() {
        if hay[i..i + n] == needle[..] {
            let orig_start = hay_to_orig[i];
            let orig_end = hay_to_orig[i + n - 1];
            if orig_start <= orig_end && orig_end < page.chars.len() {
                let rects = merge_char_rects(&page.chars[orig_start..=orig_end]);
                let match_len = orig_end - orig_start + 1;
                out.push((orig_start, match_len, rects));
            }
            i += n;
        } else {
            i += 1;
        }
    }
    out
}

fn normalize_query(query: &str, match_case: bool) -> Vec<char> {
    let mut needle = Vec::new();
    for ch in query.trim().chars() {
        if ch.is_whitespace() {
            if needle.last() != Some(&' ') {
                needle.push(' ');
            }
        } else if !match_case {
            needle.extend(ch.to_lowercase());
        } else {
            needle.push(ch);
        }
    }
    needle
}
