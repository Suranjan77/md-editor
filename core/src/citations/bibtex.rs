//! BibTeX entry parser and author/year formatting helpers.

use std::collections::BTreeMap;

use super::CitationEntry;

/// Parse BibTeX entries (`@article{key, ...}`, etc.), ignoring `@comment`, `@string`, `@preamble`.
pub fn parse_bibtex(input: &str) -> Vec<CitationEntry> {
    let mut entries = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] != b'@' {
            i += 1;
            continue;
        }
        let type_start = i + 1;
        let mut t_end = type_start;
        while t_end < bytes.len()
            && (bytes[t_end].is_ascii_alphanumeric() || matches!(bytes[t_end], b'_' | b'-'))
        {
            t_end += 1;
        }
        let entry_type = &input[type_start..t_end];
        let mut cursor = skip_ws(input, t_end);
        let Some(open) = bytes
            .get(cursor)
            .copied()
            .filter(|&b| b == b'{' || b == b'(')
        else {
            i = t_end.max(i + 1);
            continue;
        };
        let close = if open == b'{' { b'}' } else { b')' };
        cursor += 1;

        let Some((body, next_idx)) = read_balanced_body(input, cursor, open, close) else {
            break;
        };
        i = next_idx;

        if entry_type.eq_ignore_ascii_case("comment")
            || entry_type.eq_ignore_ascii_case("string")
            || entry_type.eq_ignore_ascii_case("preamble")
        {
            continue;
        }

        if let Some(entry) = parse_bibtex_body(body) {
            entries.push(entry);
        }
    }

    entries
}

fn read_balanced_body(input: &str, start: usize, open: u8, close: u8) -> Option<(&str, usize)> {
    let bytes = input.as_bytes();
    let mut depth = 1usize;
    let mut i = start;
    let mut in_quotes = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && in_quotes && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if b == b'"' && depth == 1 {
            in_quotes = !in_quotes;
        } else if !in_quotes {
            if b == open {
                depth += 1;
            } else if b == close {
                depth -= 1;
                if depth == 0 {
                    return Some((&input[start..i], i + 1));
                }
            }
        }
        i += 1;
    }
    None
}

fn parse_bibtex_body(body: &str) -> Option<CitationEntry> {
    let comma = body.find(',')?;
    let key = body[..comma].trim().to_string();
    if key.is_empty() {
        return None;
    }
    let fields = parse_bibtex_fields(&body[comma + 1..]);
    let title = fields
        .get("title")
        .map(|raw| clean_bibtex_text(raw))
        .unwrap_or_default();
    let author = fields
        .get("author")
        .map(|raw| format_authors(raw))
        .unwrap_or_default();
    let year = fields
        .get("year")
        .or_else(|| fields.get("date"))
        .and_then(|raw| extract_year(raw));

    let display = match (author.is_empty(), &year) {
        (false, Some(y)) => format!("{author} ({y})"),
        (false, None) => author.clone(),
        (true, Some(y)) => format!("{key} ({y})"),
        (true, None) => key.clone(),
    };

    Some(CitationEntry {
        key,
        display,
        title,
        author,
        year,
        pdf_path: None,
    })
}

fn parse_bibtex_fields(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let bytes = raw.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        i = skip_ws(raw, i);
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b',' {
            i += 1;
            continue;
        }
        let name_start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'-'))
        {
            i += 1;
        }
        let field_name = raw[name_start..i].to_ascii_lowercase();
        i = skip_ws(raw, i);
        if bytes.get(i).copied() != Some(b'=') {
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            continue;
        }
        i = skip_ws(raw, i + 1);
        let (value, next) = read_field_value(raw, i);
        i = next;
        if !field_name.is_empty() {
            map.insert(field_name, value);
        }
    }

    map
}

fn read_field_value(raw: &str, mut i: usize) -> (String, usize) {
    let bytes = raw.as_bytes();
    let mut parts = Vec::new();
    loop {
        i = skip_ws(raw, i);
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'{' => {
                if let Some((inner, next)) = read_balanced_body(raw, i + 1, b'{', b'}') {
                    parts.push(inner.to_string());
                    i = next;
                } else {
                    parts.push(raw[i + 1..].to_string());
                    i = bytes.len();
                    break;
                }
            }
            b'"' => {
                let (inner, next) = read_quoted_value(raw, i + 1);
                parts.push(inner);
                i = next;
            }
            _ => {
                let start = i;
                while i < bytes.len() && !matches!(bytes[i], b',' | b'#') {
                    i += 1;
                }
                parts.push(raw[start..i].trim().to_string());
            }
        }
        i = skip_ws(raw, i);
        if bytes.get(i).copied() == Some(b'#') {
            i += 1;
            continue;
        }
        if bytes.get(i).copied() == Some(b',') {
            i += 1;
        }
        break;
    }
    (parts.concat(), i)
}

fn read_quoted_value(raw: &str, start: usize) -> (String, usize) {
    let bytes = raw.as_bytes();
    let mut i = start;
    let mut depth = 0usize;
    let mut out = String::new();
    while i < bytes.len() {
        let ch = raw[i..].chars().next().unwrap_or_default();
        if ch == '\\' && i + 1 < bytes.len() {
            let next_ch = raw[i + 1..].chars().next().unwrap_or_default();
            out.push(next_ch);
            i += 1 + next_ch.len_utf8();
            continue;
        }
        if ch == '{' {
            depth += 1;
        } else if ch == '}' {
            depth = depth.saturating_sub(1);
        } else if ch == '"' && depth == 0 {
            return (out, i + 1);
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, bytes.len())
}

fn skip_ws(s: &str, mut i: usize) -> usize {
    let bytes = s.as_bytes();
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

pub(super) fn clean_bibtex_text(raw: &str) -> String {
    let without_braces: String = raw.chars().filter(|&c| c != '{' && c != '}').collect();
    without_braces
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn format_authors(raw: &str) -> String {
    let authors = split_bibtex_authors(raw);
    format_author_list(&authors)
}

pub(super) fn format_author_list(authors: &[String]) -> String {
    let surnames: Vec<String> = authors
        .iter()
        .map(|a| extract_surname(a))
        .filter(|s| !s.is_empty())
        .collect();
    match surnames.as_slice() {
        [] => String::new(),
        [only] => only.clone(),
        [first, second] => format!("{first} & {second}"),
        [first, ..] => format!("{first} et al."),
    }
}

pub(super) fn first_author_surname(formatted: &str) -> &str {
    formatted
        .strip_suffix(" et al.")
        .or_else(|| formatted.split(" & ").next())
        .unwrap_or(formatted)
        .trim()
}

fn split_bibtex_authors(raw: &str) -> Vec<String> {
    let mut authors = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let bytes = raw.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if depth == 0
            && i + 5 <= bytes.len()
            && bytes[i].is_ascii_whitespace()
            && bytes[i + 1..i + 4].eq_ignore_ascii_case(b"and")
            && bytes[i + 4].is_ascii_whitespace()
        {
            authors.push(current.trim().to_string());
            current.clear();
            i += 4;
            continue;
        }
        let ch = raw[i..].chars().next().unwrap_or_default();
        if ch == '{' {
            depth += 1;
        } else if ch == '}' {
            depth = depth.saturating_sub(1);
        }
        current.push(ch);
        i += ch.len_utf8();
    }
    if !current.trim().is_empty() {
        authors.push(current.trim().to_string());
    }
    authors
}

pub(super) fn extract_surname(author: &str) -> String {
    let trimmed = author.trim();
    if let Some((surname, _)) = trimmed.split_once(',') {
        return clean_bibtex_text(surname);
    }
    let clean = clean_bibtex_text(trimmed);
    clean.split_whitespace().last().unwrap_or("").to_string()
}

pub(super) fn extract_year(raw: &str) -> Option<String> {
    let clean = clean_bibtex_text(raw);
    let chars: Vec<char> = clean.chars().collect();
    for window in chars.windows(4) {
        if window.iter().all(|c| c.is_ascii_digit()) {
            let year: String = window.iter().collect();
            if let Ok(num) = year.parse::<u16>()
                && (1000..=2999).contains(&num)
            {
                return Some(year);
            }
        }
    }
    None
}
