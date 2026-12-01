//! Inline `#tag` parsing for the Markdown highlighter.

use super::StyledSpan;

fn is_tag_preceder(prev: Option<char>) -> bool {
    prev.is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '[' | '{' | ',' | ';' | '"' | '\''))
}

fn is_segment_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn scan_tag_name(chars: &[char], hash_idx: usize) -> Option<String> {
    let start = hash_idx + 1;
    if !chars.get(start).is_some_and(char::is_ascii_alphabetic) {
        return None;
    }
    let mut end = start + 1;
    while chars.get(end).is_some_and(|c| is_segment_char(*c)) {
        end += 1;
    }
    while chars.get(end) == Some(&'/') && chars.get(end + 1).is_some_and(|c| is_segment_char(*c)) {
        end += 1;
        while chars.get(end).is_some_and(|c| is_segment_char(*c)) {
            end += 1;
        }
    }
    if chars.get(end) == Some(&'#')
        || (chars.get(end) == Some(&'/') && chars.get(end + 1) == Some(&'/'))
    {
        return None;
    }
    Some(chars[start..end].iter().collect())
}

/// Whether `chars[i]` (`'#'`) starts a valid inline `#tag`.
pub(super) fn can_start_tag(chars: &[char], i: usize) -> bool {
    let prev = i.checked_sub(1).map(|idx| chars[idx]);
    is_tag_preceder(prev) && scan_tag_name(chars, i).is_some()
}

/// `#tag` at `i`; returns the index after the tag name.
pub(super) fn inline_tag(chars: &[char], i: usize, spans: &mut Vec<StyledSpan>) -> Option<usize> {
    let prev = i.checked_sub(1).map(|idx| chars[idx]);
    if !is_tag_preceder(prev) {
        return None;
    }
    let name = scan_tag_name(chars, i)?;
    let end = i + 1 + name.len();
    spans.push(StyledSpan {
        text: format!("#{name}"),
        display_text: None,
        color: crate::design::tokens().accent,
        is_link: true,
        link_target: Some(format!("tag:{}", name.to_ascii_lowercase())),
        ..StyledSpan::plain("")
    });
    Some(end)
}
