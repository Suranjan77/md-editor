//! Inline hierarchical `#tag` pill styling for the Markdown editor.

use super::StyledSpan;

/// Parse an inline `#tag` (or hierarchical `#ml/attention`) starting at `chars[i] == '#'`.
/// Uses the exact same lexical rules as `md_editor_core::tags::is_valid_tag` so
/// `#include`, `#![...]`, `#123`, and `#18181b` stay plain text.
pub(super) fn inline_tag(chars: &[char], i: usize, spans: &mut Vec<StyledSpan>) -> Option<usize> {
    if i > 0 && !chars[i - 1].is_whitespace() {
        return None;
    }
    let mut end = i + 1;
    while end < chars.len() {
        let ch = chars[end];
        if ch.is_alphanumeric() || matches!(ch, '_' | '-' | '/') {
            end += 1;
        } else {
            break;
        }
    }
    while end > i + 1 && matches!(chars[end - 1], '-' | '/') {
        end -= 1;
    }
    if end <= i + 1 {
        return None;
    }
    // Must end at EOL, whitespace, or non-tag punctuation (never `#![allow]` or `foo#bar`).
    if let Some(&after) = chars.get(end)
        && (after.is_alphanumeric() || matches!(after, '_' | '/' | '#'))
    {
        return None;
    }
    let body: String = chars[i + 1..end].iter().collect();
    if !md_editor_core::tags::is_valid_tag(&body) {
        return None;
    }
    let raw: String = chars[i..end].iter().collect();
    spans.push(StyledSpan {
        text: raw,
        display_text: None,
        color: crate::design::tokens().accent,
        font_size: 13.5,
        is_code: true,
        ..StyledSpan::plain("")
    });
    Some(end)
}
