//! Tag extraction (`#tag` and YAML frontmatter `tags:`) and tag query helpers.

use std::collections::BTreeSet;
use std::ops::Range;

use super::code_spans::{code_ranges, in_code};
use super::wikilink_ranges;

/// Maximum lines scanned for a closing `---` / `...` on YAML frontmatter,
/// matching the editor highlighter.
const FRONTMATTER_MAX_LINES: usize = 200;

/// Extract all normalized (lowercase, without `#`) tags from `content`,
/// combining YAML frontmatter `tags:` and inline `#tags`.
pub(crate) fn extract_tags(content: &str) -> BTreeSet<String> {
    let mut tags = BTreeSet::new();
    if let Some((_, yaml)) = frontmatter_block(content) {
        extract_frontmatter_tags(yaml, &mut tags);
    }
    for (_, tag) in find_inline_tag_matches(content) {
        tags.insert(tag);
    }
    tags
}

/// Find `(byte_offset, normalized_tag)` for every inline `#tag` in `content`
/// outside frontmatter, fenced/inline code, math, wikilinks, and markdown links.
pub(crate) fn find_inline_tag_matches(content: &str) -> Vec<(usize, String)> {
    let excluded = excluded_ranges(content);
    let mut matches = Vec::new();
    let mut prev: Option<char> = None;
    let mut iter = content.char_indices();

    while let Some((idx, ch)) = iter.next() {
        if ch == '#' && !in_code(&excluded, idx) && is_tag_preceder(prev) {
            let rest = &content[idx + 1..];
            if let Some(name) = scan_tag_name(rest) {
                matches.push((idx, name.to_ascii_lowercase()));
                // Advance iterator past `name` so nested `/` segments aren't re-examined.
                let end = idx + 1 + name.len();
                let mut last = ch;
                for (next_idx, next_ch) in iter.by_ref() {
                    last = next_ch;
                    if next_idx + next_ch.len_utf8() >= end {
                        break;
                    }
                }
                prev = Some(last);
                continue;
            }
        }
        prev = Some(ch);
    }

    matches
}

/// Parse a search query like `#ml`, `#ml/attention`, or `tag:ml` into a
/// normalized tag query, or `None` if it is not a tag query.
pub(crate) fn parse_tag_query(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let body = if let Some(rest) = trimmed.strip_prefix('#') {
        rest
    } else if trimmed.len() >= 4 && trimmed[..4].eq_ignore_ascii_case("tag:") {
        trimmed[4..].strip_prefix('#').unwrap_or(&trimmed[4..])
    } else {
        return None;
    };
    let clean = body.trim_end_matches('/');
    is_valid_tag_name(clean).then(|| clean.to_ascii_lowercase())
}

/// Normalize a user-supplied tag name (`"#ML/Attention"` → `Some("ml/attention")`).
pub(crate) fn normalize_tag_input(raw: &str) -> Option<String> {
    let clean = raw.trim().trim_start_matches('#').trim_end_matches('/');
    is_valid_tag_name(clean).then(|| clean.to_ascii_lowercase())
}

/// Whether `tag` equals `query` or is a subtag under `query/` (both lowercase).
pub(crate) fn tag_matches_query(tag: &str, query: &str) -> bool {
    tag == query
        || (tag.len() > query.len()
            && tag.starts_with(query)
            && tag.as_bytes().get(query.len()) == Some(&b'/'))
}

/// Whether `s` conforms to `[A-Za-z][A-Za-z0-9_-]*(?:/[A-Za-z0-9_-]+)*`.
pub(crate) fn is_valid_tag_name(s: &str) -> bool {
    let Some(scanned) = scan_tag_name(s) else {
        return false;
    };
    scanned.len() == s.len()
}

fn is_tag_preceder(prev: Option<char>) -> bool {
    prev.is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '[' | '{' | ',' | ';' | '"' | '\''))
}

fn is_segment_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn scan_tag_name(rest: &str) -> Option<&str> {
    let bytes = rest.as_bytes();
    if !bytes.first().is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }
    let mut end = 1;
    while end < bytes.len() && is_segment_byte(bytes[end]) {
        end += 1;
    }
    while bytes.get(end) == Some(&b'/') && bytes.get(end + 1).is_some_and(|b| is_segment_byte(*b)) {
        end += 1;
        while end < bytes.len() && is_segment_byte(bytes[end]) {
            end += 1;
        }
    }
    if bytes.get(end) == Some(&b'#') || rest[end..].starts_with("//") {
        return None;
    }
    Some(&rest[..end])
}

/// Byte range of the leading YAML frontmatter block and its inner YAML text.
pub(crate) fn frontmatter_block(content: &str) -> Option<(Range<usize>, &str)> {
    let mut lines = content.split_inclusive('\n');
    let first = lines.next()?;
    if first.trim_end_matches(['\r', '\n']).trim_end() != "---" {
        return None;
    }
    let inner_start = first.len();
    let mut offset = inner_start;
    for (idx, line) in lines.enumerate() {
        if idx >= FRONTMATTER_MAX_LINES {
            break;
        }
        let line_start = offset;
        offset += line.len();
        if matches!(
            line.trim_end_matches(['\r', '\n']).trim_end(),
            "---" | "..."
        ) {
            return Some((0..offset, &content[inner_start..line_start]));
        }
    }
    None
}

fn extract_frontmatter_tags(yaml: &str, out: &mut BTreeSet<String>) {
    let mut in_tags_list = false;
    for raw_line in yaml.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if in_tags_list {
            if let Some(item) = trimmed.strip_prefix('-')
                && (item.is_empty() || item.starts_with(char::is_whitespace))
            {
                let item = strip_yaml_comment(item.trim());
                push_tag_token(item, out);
                continue;
            }
            in_tags_list = false;
        }

        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("tags") {
            continue;
        }
        let value = strip_yaml_comment(value.trim());
        if value.is_empty() {
            in_tags_list = true;
            continue;
        }
        let inner = value
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(value);
        for part in inner.split(',') {
            push_tag_token(part.trim(), out);
        }
    }
}

fn strip_yaml_comment(value: &str) -> &str {
    let bytes = value.as_bytes();
    let mut quote: Option<u8> = None;
    for (i, &b) in bytes.iter().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'#'
                && (i == 0 || bytes[i - 1].is_ascii_whitespace())
                && bytes
                    .get(i + 1)
                    .is_none_or(|next| next.is_ascii_whitespace() || *next == b'#') =>
            {
                return value[..i].trim_end();
            }
            None => {}
        }
    }
    value
}

fn push_tag_token(raw: &str, out: &mut BTreeSet<String>) {
    let unquoted = raw
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(raw)
        .trim();
    let clean = unquoted.strip_prefix('#').unwrap_or(unquoted);
    if is_valid_tag_name(clean) {
        out.insert(clean.to_ascii_lowercase());
    }
}

fn excluded_ranges(content: &str) -> Vec<Range<usize>> {
    let code = code_ranges(content);
    let mut ranges = code.clone();
    if let Some((fm_range, _)) = frontmatter_block(content) {
        ranges.push(fm_range);
    }
    for range in wikilink_ranges(content) {
        if !in_code(&code, range.start) {
            ranges.push(range);
        }
    }
    collect_math_ranges(content, &code, &mut ranges);
    collect_markdown_link_ranges(content, &code, &mut ranges);
    merge_ranges(ranges)
}

fn collect_math_ranges(content: &str, code: &[Range<usize>], out: &mut Vec<Range<usize>>) {
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if bytes[i] != b'$' || in_code(code, i) {
            i += 1;
            continue;
        }
        if bytes.get(i + 1) == Some(&b'$') {
            if let Some(rel_end) = find_closing_double_dollar(content, i + 2, code) {
                let end = i + 2 + rel_end + 2;
                out.push(i..end);
                i = end;
                continue;
            }
            i += 2;
        } else {
            // Inline `$...$` on the same line.
            let line_end = content[i + 1..].find('\n').map_or(len, |rel| i + 1 + rel);
            if let Some(rel_end) = content[i + 1..line_end].find('$') {
                let close = i + 1 + rel_end;
                if !in_code(code, close) {
                    out.push(i..close + 1);
                    i = close + 1;
                    continue;
                }
            }
            i += 1;
        }
    }
}

fn find_closing_double_dollar(content: &str, from: usize, code: &[Range<usize>]) -> Option<usize> {
    let mut pos = from;
    while let Some(rel) = content[pos..].find("$$") {
        let abs = pos + rel;
        if !in_code(code, abs) {
            return Some(abs - from);
        }
        pos = abs + 2;
    }
    None
}

fn collect_markdown_link_ranges(content: &str, code: &[Range<usize>], out: &mut Vec<Range<usize>>) {
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if bytes[i] != b'[' || in_code(code, i) {
            i += 1;
            continue;
        }
        // Skip `[[...]]` (handled as wikilinks).
        if bytes.get(i + 1) == Some(&b'[') {
            i += 2;
            continue;
        }
        if let Some(end_url) = markdown_link_end(bytes, i + 1) {
            let start = if i > 0 && bytes[i - 1] == b'!' {
                i - 1
            } else {
                i
            };
            out.push(start..end_url + 1);
            i = end_url + 1;
        } else {
            i += 1;
        }
    }
}

/// Mirror `inline::bracket_then_paren` on UTF-8 bytes within a single line.
fn markdown_link_end(bytes: &[u8], from: usize) -> Option<usize> {
    let mut close = from;
    while close < bytes.len() && bytes[close] != b']' && bytes[close] != b'\n' {
        close += 1;
    }
    if bytes.get(close) != Some(&b']') || bytes.get(close + 1) != Some(&b'(') {
        return None;
    }
    let mut i = close + 2;
    while bytes.get(i) == Some(&b' ') {
        i += 1;
    }
    let dest_start = i;
    if bytes.get(i) == Some(&b'<') {
        i += 1;
        while i < bytes.len() && !matches!(bytes[i], b'>' | b'<' | b'\n') {
            i += 1;
        }
        if bytes.get(i) != Some(&b'>') {
            return None;
        }
        i += 1;
    } else {
        let mut depth = 0usize;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' if bytes.get(i + 1).is_some_and(|n| matches!(n, b'(' | b')')) => i += 1,
                b'(' => depth += 1,
                b')' if depth == 0 => break,
                b')' => depth -= 1,
                b if b.is_ascii_whitespace() => break,
                _ => {}
            }
            i += 1;
        }
        if depth > 0 {
            return None;
        }
    }
    let dest_end = i;
    while bytes.get(i).is_some_and(|b| matches!(b, b' ' | b'\t')) {
        i += 1;
    }
    if let Some(&open @ (b'"' | b'\'' | b'(')) = bytes.get(i)
        && i > dest_end
        && dest_end >= dest_start
    {
        let shut = if open == b'(' { b')' } else { open };
        i += 1;
        while i < bytes.len() && bytes[i] != shut && bytes[i] != b'\n' {
            i += 1;
        }
        if bytes.get(i) != Some(&shut) {
            return None;
        }
        i += 1;
        while bytes.get(i).is_some_and(|b| matches!(b, b' ' | b'\t')) {
            i += 1;
        }
    }
    (bytes.get(i) == Some(&b')')).then_some(i)
}

fn merge_ranges(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if let Some(last) = merged.last_mut()
            && r.start <= last.end
        {
            last.end = last.end.max(r.end);
        } else {
            merged.push(r);
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_inline_and_hierarchical_tags_and_ignores_false_positives() {
        let content = concat!(
            "# Heading Title\n",
            "## Subheading\n",
            "Intro #ml and #ML/Attention and (#cs-101/week_2) and \"#quoted\" and '#single'.\n",
            "Trailing slash #todo/ stops before slash; #a/b/ too.\n",
            "Ignore #123 # ### word#frag http://x#frag https://a.b/#sec &#39; #bad#tag #bad//tag.\n",
            "Ignore `#code_tag`.\n```\n#fenced_tag\n```\n",
            "Ignore $a + #math_tag$ and $$\n#block_math_tag\n$$\n",
            "Ignore [[Note#heading]] and [[#local_heading]] and [link #in_label](http://x#frag) and ![img #alt](pic.png).\n",
        );

        let tags = extract_tags(content);
        assert_eq!(
            tags,
            [
                "a/b",
                "cs-101/week_2",
                "ml",
                "ml/attention",
                "quoted",
                "single",
                "todo"
            ]
            .into_iter()
            .map(str::to_string)
            .collect()
        );
    }

    #[test]
    fn extracts_frontmatter_tags_in_all_yaml_forms() {
        let inline_brackets = "---\ntitle: \"#not_a_tag\"\ntags: [ML, #attention, 'cs-101/week_2']\n---\nBody #body\n";
        assert_eq!(
            extract_tags(inline_brackets),
            ["attention", "body", "cs-101/week_2", "ml"]
                .into_iter()
                .map(str::to_string)
                .collect()
        );

        let csv_tags = "---\ntags: ml, attention\n---\n";
        assert_eq!(
            extract_tags(csv_tags),
            ["attention", "ml"]
                .into_iter()
                .map(str::to_string)
                .collect()
        );

        let list_tags = "---\ntags:\n  - #ML\n  - systems/rust\n  - 123\n---\n";
        assert_eq!(
            extract_tags(list_tags),
            ["ml", "systems/rust"]
                .into_iter()
                .map(str::to_string)
                .collect()
        );
    }

    #[test]
    fn parses_tag_queries_and_matches_hierarchically() {
        assert_eq!(parse_tag_query("#ML"), Some("ml".into()));
        assert_eq!(
            parse_tag_query("tag:ml/attention"),
            Some("ml/attention".into())
        );
        assert_eq!(parse_tag_query("tag:#ML/"), Some("ml".into()));
        assert_eq!(parse_tag_query("#123"), None);
        assert_eq!(parse_tag_query("plain words"), None);

        assert!(tag_matches_query("ml", "ml"));
        assert!(tag_matches_query("ml/attention", "ml"));
        assert!(!tag_matches_query("ml-basics", "ml"));
    }
}
