//! Unified hierarchical `#tags` extraction (inline body + YAML frontmatter),
//! strict lexical validation, and vault-wide tag aggregation.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use crate::file_index;
use crate::state::AppState;

/// C/C++ preprocessor keywords rejected as inline tags so code-adjacent notes
/// never turn `#include` or `#pragma` into tags.
const PREPROCESSOR_KEYWORDS: &[&str] = &[
    "include", "define", "undef", "ifdef", "ifndef", "endif", "pragma", "elif", "else", "error",
    "warning", "line",
];

/// Extract all normalized, deduplicated hierarchical tags (without leading `#`,
/// lowercased) from both YAML frontmatter `tags:` and inline body text.
pub fn extract_tags(content: &str) -> Vec<String> {
    let mut tags = BTreeSet::new();
    let body_start = extract_frontmatter_tags(content, &mut tags);
    extract_inline_tags(&content[body_start..], &mut tags);
    tags.into_iter().collect()
}

/// Byte ranges (including the leading `#`) of valid inline `#tags` on a single
/// non-code Markdown line. Used by the editor highlighter to style tag pills.
pub fn extract_inline_tag_ranges(line: &str) -> Vec<Range<usize>> {
    let code = file_index::code_ranges(line);
    let link_ranges = link_and_url_ranges(line);
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'#' {
            i += 1;
            continue;
        }
        // Must be preceded by start-of-line or whitespace (never `[[Note#Heading]]`,
        // `pdf://...#page=2`, or `word#frag`).
        let boundary_ok = i == 0 || {
            let prev = line[..i].chars().next_back();
            prev.is_some_and(char::is_whitespace)
        };
        if !boundary_ok || file_index::in_code(&code, i) || in_ranges(&link_ranges, i) {
            i += 1;
            continue;
        }
        let body_start = i + 1;
        let body_end = scan_tag_body(line, body_start);
        if body_end > body_start {
            let raw = &line[body_start..body_end];
            // Ensure the tag ends at EOL, whitespace, or non-tag punctuation
            // (never mid-word or before `[` like `#![allow]`).
            let trailing_ok = line[body_end..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '/' && c != '#');
            if trailing_ok && is_valid_tag(raw) {
                out.push(i..body_end);
                i = body_end;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Whether `tag` matches `filter` hierarchically: `"ml/attention"` matches
/// `"ml"` and `"ml/attention"`, but not `"mlops"`. Both inputs are normalized
/// (leading `#` stripped, lowercased).
pub fn tag_matches_filter(tag: &str, filter: &str) -> bool {
    let tag = tag.trim().trim_start_matches('#').to_ascii_lowercase();
    let filter = filter.trim().trim_start_matches('#').to_ascii_lowercase();
    if filter.is_empty() {
        return true;
    }
    tag == filter || (tag.starts_with(&filter) && tag.as_bytes().get(filter.len()) == Some(&b'/'))
}

/// Validate a raw tag body (without leading `#`).
///
/// Rules:
/// - Must be one or more `/`-separated segments (no leading/trailing/empty segments).
/// - Each segment starts with an alphabetic character (rejects pure digits `#123`,
///   `#![...]`, and hex literals starting with digits like `#18181b`).
/// - Remaining characters in a segment may be alphanumeric, `_`, or `-`.
/// - Rejects 3/6/8-char pure hex color literals (`#fff`, `#ff00aa`, `#18181b`)
///   and C/C++ preprocessor directives (`#include`, `#define`, etc.).
pub fn is_valid_tag(raw: &str) -> bool {
    if raw.is_empty() || raw.starts_with('/') || raw.ends_with('/') {
        return false;
    }
    let lower = raw.to_ascii_lowercase();
    if PREPROCESSOR_KEYWORDS.contains(&lower.as_str()) {
        return false;
    }
    if is_hex_color_literal(&lower) {
        return false;
    }
    let mut seg_count = 0usize;
    for (idx, seg) in raw.split('/').enumerate() {
        if seg.is_empty() {
            return false;
        }
        let mut chars = seg.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        // First segment must start with a letter (rejects `#123`, `#![...]`,
        // `#18181b`); sub-segments after `/` may start with digits (`#research/2026`).
        if idx == 0 && !first.is_alphabetic() {
            return false;
        }
        if idx > 0 && !first.is_alphanumeric() {
            return false;
        }
        if !chars.all(|c| c.is_alphanumeric() || c == '_' || c == '-') {
            return false;
        }
        seg_count += 1;
    }
    seg_count > 0
}

fn is_hex_color_literal(lower: &str) -> bool {
    if !matches!(lower.len(), 3 | 6 | 8) {
        return false;
    }
    if !lower.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    // Reject all-hex 3/6/8-char strings containing a digit (e.g. `#18181b`,
    // `#ff00aa`, `#f0a`) plus the ubiquitous `#fff` / `#ffffff` literals.
    lower.bytes().any(|b| b.is_ascii_digit()) || lower == "fff" || lower == "ffffff"
}

fn scan_tag_body(text: &str, start: usize) -> usize {
    let mut end = start;
    for (rel, ch) in text[start..].char_indices() {
        if ch.is_alphanumeric() || matches!(ch, '_' | '-' | '/') {
            end = start + rel + ch.len_utf8();
        } else {
            break;
        }
    }
    // Trim trailing `-` or `/` that may be sentence punctuation.
    while end > start && matches!(text.as_bytes()[end - 1], b'-' | b'/') {
        end -= 1;
    }
    end
}

fn extract_inline_tags(body: &str, out: &mut BTreeSet<String>) {
    let code = file_index::code_ranges(body);
    let links = link_and_url_ranges(body);
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'#' {
            i += 1;
            continue;
        }
        let boundary_ok = i == 0 || {
            let prev = body[..i].chars().next_back();
            prev.is_some_and(char::is_whitespace)
        };
        if !boundary_ok || file_index::in_code(&code, i) || in_ranges(&links, i) {
            i += 1;
            continue;
        }
        let body_start = i + 1;
        let body_end = scan_tag_body(body, body_start);
        if body_end > body_start {
            let raw = &body[body_start..body_end];
            let trailing_ok = body[body_end..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '/' && c != '#');
            if trailing_ok && is_valid_tag(raw) {
                out.insert(raw.to_ascii_lowercase());
                i = body_end;
                continue;
            }
        }
        i += 1;
    }
}

/// Parse YAML frontmatter `tags:` (inline array or bullet list) and return the
/// byte offset where the body begins (0 if no valid frontmatter block exists).
fn extract_frontmatter_tags(content: &str, out: &mut BTreeSet<String>) -> usize {
    let mut lines = content.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return 0;
    };
    if first.trim_end_matches(['\r', '\n']).trim_end() != "---" {
        return 0;
    }

    let mut offset = first.len();
    let mut yaml_lines: Vec<&str> = Vec::new();
    let mut closed = false;
    for line in lines.take(200) {
        offset += line.len();
        let trimmed = line.trim_end_matches(['\r', '\n']).trim_end();
        if trimmed == "---" || trimmed == "..." {
            closed = true;
            break;
        }
        yaml_lines.push(line.trim_end_matches(['\r', '\n']));
    }
    if !closed {
        return 0;
    }

    let mut in_tags_list = false;
    for line in yaml_lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("tags:") {
            let rest = rest.trim();
            if rest.is_empty() {
                in_tags_list = true;
            } else {
                in_tags_list = false;
                let inner = rest
                    .strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .unwrap_or(rest);
                for item in inner.split(',') {
                    insert_yaml_tag(item, out);
                }
            }
            continue;
        }
        if in_tags_list {
            if let Some(item) = trimmed.strip_prefix('-') {
                insert_yaml_tag(item, out);
            } else if !line.starts_with([' ', '\t']) {
                in_tags_list = false;
            }
        }
    }

    offset
}

fn insert_yaml_tag(raw: &str, out: &mut BTreeSet<String>) {
    let cleaned = raw
        .trim()
        .trim_matches(['"', '\''])
        .trim()
        .trim_start_matches('#');
    if is_valid_tag(cleaned) {
        out.insert(cleaned.to_ascii_lowercase());
    }
}

/// Byte ranges of `[[...]]` wikilinks and `[...](...)` Markdown link targets so
/// `#Heading` or `pdf://...#page=2` inside links are never treated as tags.
fn link_and_url_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = file_index::wikilink_ranges(text).collect();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b']' && bytes[i + 1] == b'(' {
            let start = i + 2;
            let mut depth = 1usize;
            let mut j = start;
            while j < bytes.len() && bytes[j] != b'\n' {
                match bytes[j] {
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            ranges.push(start..j);
                            i = j;
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
        }
        i += 1;
    }
    ranges
}

fn in_ranges(ranges: &[Range<usize>], offset: usize) -> bool {
    ranges.iter().any(|r| r.contains(&offset))
}

/// Collect every tag across all Markdown notes currently indexed in `file_search`,
/// returning `(tag, note_count)` sorted by count descending, then alphabetically.
pub fn collect_vault_tags(state: &AppState) -> Vec<(String, usize)> {
    let Ok(db) = state.db.lock() else {
        return Vec::new();
    };
    let Ok(mut stmt) = db.prepare(
        "SELECT content FROM file_search WHERE lower(path) LIKE '%.md' OR lower(path) LIKE '%.markdown'",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) else {
        return Vec::new();
    };

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for content in rows.flatten() {
        for tag in extract_tags(&content) {
            *counts.entry(tag).or_insert(0) += 1;
        }
    }
    let mut out: Vec<(String, usize)> = counts.into_iter().collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_hierarchical_inline_and_frontmatter_tags() {
        let doc = "\
---
title: Attention Notes
tags: [ML/Attention, \"#systems/consensus\"]
---
# Heading is not a tag

Studying #ml/attention and #Research/2026-notes today.
";
        let tags = extract_tags(doc);
        assert_eq!(
            tags,
            vec!["ml/attention", "research/2026-notes", "systems/consensus"]
        );
    }

    #[test]
    fn extracts_yaml_bullet_list_tags() {
        let doc = "\
---
tags:
  - ml/transformers
  - '#systems/raft'
other: value
---
Body with #inline-tag.
";
        assert_eq!(
            extract_tags(doc),
            vec!["inline-tag", "ml/transformers", "systems/raft"]
        );
    }

    #[test]
    fn rejects_lexical_edge_cases() {
        let doc = "\
#include <stdio.h>
#define MAX 10
#![allow(dead_code)]
Color #18181b and #fff and #ff00aa and #123
Link [[Note#Heading]] and [PDF](pdf://papers/a.pdf#page=2)
Inline code `#not-a-tag` and word#not-a-tag
```rust
let x = \"#fenced-not-a-tag\";
```
Real tag: #ml/attention!
";
        assert_eq!(extract_tags(doc), vec!["ml/attention"]);
        assert!(extract_inline_tag_ranges("#include <stdio.h>").is_empty());
        assert!(extract_inline_tag_ranges("#![allow(unused)]").is_empty());
        assert!(extract_inline_tag_ranges("color #18181b #123").is_empty());
        assert!(extract_inline_tag_ranges("see [[Note#Heading]]").is_empty());
        assert!(extract_inline_tag_ranges("see [p](pdf://a.pdf#page=2)").is_empty());
        assert_eq!(
            extract_inline_tag_ranges("hello #ml/attention world"),
            vec![6..19]
        );
    }

    #[test]
    fn hierarchical_filter_matches_prefix_segments_only() {
        assert!(tag_matches_filter("ml/attention", "ml"));
        assert!(tag_matches_filter("ml/attention", "#ML"));
        assert!(tag_matches_filter("ml/attention", "ml/attention"));
        assert!(!tag_matches_filter("mlops", "ml"));
        assert!(!tag_matches_filter("ml/attention", "attention"));
    }
}
