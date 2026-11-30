//! Pure-Rust embedded PDF metadata extraction (`/Title`, `/Author`, year, DOI,
//! arXiv) for `@` citation autocomplete on raw downloaded PDFs.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Maximum bytes read from the head and tail of a PDF file to inspect `/Info`
/// and XMP metadata without loading multi-hundred-megabyte papers into RAM.
const SCAN_WINDOW_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PdfEmbeddedMeta {
    pub title: Option<String>,
    pub author: Option<String>,
    pub year: Option<String>,
    pub doi: Option<String>,
    pub arxiv: Option<String>,
}

impl PdfEmbeddedMeta {
    pub(super) fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.author.is_none()
            && self.year.is_none()
            && self.doi.is_none()
            && self.arxiv.is_none()
    }
}

/// Read embedded metadata from `path` (head + tail windows only).
pub(super) fn read_pdf_metadata(path: &Path) -> PdfEmbeddedMeta {
    let Ok(mut file) = File::open(path) else {
        return PdfEmbeddedMeta::default();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if len == 0 {
        return PdfEmbeddedMeta::default();
    }
    let mut buf = Vec::new();
    let head_len = (len as usize).min(SCAN_WINDOW_BYTES);
    buf.resize(head_len, 0);
    if file.read_exact(&mut buf).is_err() {
        return PdfEmbeddedMeta::default();
    }
    if len as usize > SCAN_WINDOW_BYTES {
        let tail_start = len.saturating_sub(SCAN_WINDOW_BYTES as u64);
        if file.seek(SeekFrom::Start(tail_start)).is_ok() {
            let mut tail = Vec::new();
            let _ = file.take(SCAN_WINDOW_BYTES as u64).read_to_end(&mut tail);
            buf.push(b'\n');
            buf.extend_from_slice(&tail);
        }
    }
    extract_pdf_metadata_from_bytes(&buf)
}

/// Parse `/Title`, `/Author`, `/CreationDate` year, DOI, and arXiv identifiers
/// from raw PDF bytes (`/Info` dictionary and/or XMP packet).
pub(super) fn extract_pdf_metadata_from_bytes(bytes: &[u8]) -> PdfEmbeddedMeta {
    let mut meta = PdfEmbeddedMeta::default();
    let lossy = String::from_utf8_lossy(bytes);

    meta.title = extract_pdf_dict_string(bytes, b"/Title")
        .or_else(|| extract_xmp_tag(&lossy, "dc:title"))
        .filter(|s| is_meaningful_title(s));
    meta.author = extract_pdf_dict_string(bytes, b"/Author")
        .or_else(|| extract_xmp_tag(&lossy, "dc:creator"))
        .filter(|s| !s.trim().is_empty());
    meta.year = extract_pdf_dict_string(bytes, b"/CreationDate")
        .and_then(|d| extract_pdf_date_year(&d))
        .or_else(|| {
            extract_pdf_dict_string(bytes, b"/ModDate").and_then(|d| extract_pdf_date_year(&d))
        })
        .or_else(|| {
            extract_xmp_tag(&lossy, "xmp:CreateDate").and_then(|d| extract_pdf_date_year(&d))
        });
    meta.doi = extract_doi(&lossy);
    meta.arxiv = extract_arxiv(&lossy);
    if meta.year.is_none()
        && let Some(ref arxiv) = meta.arxiv
    {
        meta.year = year_from_arxiv_id(arxiv);
    }
    meta
}

fn is_meaningful_title(s: &str) -> bool {
    let t = s.trim();
    if t.len() < 3 {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    !matches!(
        lower.as_str(),
        "untitled" | "document" | "microsoft word" | "paper" | "article"
    ) && !lower.ends_with(".pdf")
        && !lower.ends_with(".dvi")
        && !lower.ends_with(".tex")
}

fn extract_pdf_dict_string(bytes: &[u8], key: &[u8]) -> Option<String> {
    let mut pos = 0;
    while let Some(rel) = find_subslice(&bytes[pos..], key) {
        let mut i = pos + rel + key.len();
        // Key must end at whitespace or PDF delimiter `(`/ `<`.
        if bytes
            .get(i)
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
        {
            pos = i;
            continue;
        }
        while bytes.get(i).is_some_and(|b| b.is_ascii_whitespace()) {
            i += 1;
        }
        let decoded = match bytes.get(i) {
            Some(b'(') => decode_pdf_literal_string(bytes, i + 1),
            Some(b'<') if bytes.get(i + 1) != Some(&b'<') => decode_pdf_hex_string(bytes, i + 1),
            _ => None,
        };
        if let Some(val) = decoded
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            return Some(val);
        }
        pos = i.max(pos + 1);
    }
    None
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn decode_pdf_literal_string(bytes: &[u8], start: usize) -> Option<String> {
    let mut out = Vec::new();
    let mut i = start;
    let mut depth = 1usize;
    while i < bytes.len() && out.len() < 512 {
        match bytes[i] {
            b'\\' => {
                i += 1;
                let Some(&esc) = bytes.get(i) else { break };
                match esc {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'(' | b')' | b'\\' => out.push(esc),
                    b'0'..=b'7' => {
                        let mut val = (esc - b'0') as u32;
                        for _ in 0..2 {
                            if let Some(&d) = bytes.get(i + 1)
                                && (b'0'..=b'7').contains(&d)
                            {
                                val = val * 8 + (d - b'0') as u32;
                                i += 1;
                            } else {
                                break;
                            }
                        }
                        out.push((val & 0xff) as u8);
                    }
                    _ => out.push(esc),
                }
            }
            b'(' => {
                depth += 1;
                out.push(b'(');
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(decode_pdf_text_bytes(&out));
                }
                out.push(b')');
            }
            other => out.push(other),
        }
        i += 1;
    }
    None
}

fn decode_pdf_hex_string(bytes: &[u8], start: usize) -> Option<String> {
    let mut hex = Vec::new();
    let mut i = start;
    while i < bytes.len() && hex.len() < 1024 {
        let b = bytes[i];
        if b == b'>' {
            break;
        }
        if b.is_ascii_hexdigit() {
            hex.push(b);
        }
        i += 1;
    }
    if hex.len() < 2 {
        return None;
    }
    let (pairs, _) = hex.as_chunks::<2>();
    let mut raw = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let s = std::str::from_utf8(pair).ok()?;
        raw.push(u8::from_str_radix(s, 16).ok()?);
    }
    Some(decode_pdf_text_bytes(&raw))
}

fn decode_pdf_text_bytes(raw: &[u8]) -> String {
    // UTF-16BE BOM (`FE FF`), standard in PDF metadata strings.
    if raw.len() >= 2 && raw[0] == 0xFE && raw[1] == 0xFF {
        let (pairs, _) = raw[2..].as_chunks::<2>();
        let units: Vec<u16> = pairs
            .iter()
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(raw).into_owned()
}

fn extract_xmp_tag(text: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let start = text.find(&open)?;
    let rest = &text[start + open.len()..];
    let body_start = rest.find('>')? + 1;
    let end = rest[body_start..].find(&close)?;
    let inner = &rest[body_start..body_start + end];
    // Unwrap `<rdf:li ...>value</rdf:li>` if present.
    let raw = if let Some(li_start) = inner.find("<rdf:li") {
        let after_li = &inner[li_start + 7..];
        let gt = after_li.find('>')? + 1;
        let li_end = after_li[gt..].find("</rdf:li>")?;
        &after_li[gt..gt + li_end]
    } else {
        inner
    };
    let cleaned = raw.trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_string())
    }
}

fn extract_pdf_date_year(raw: &str) -> Option<String> {
    let trimmed = raw.trim().strip_prefix("D:").unwrap_or(raw.trim());
    let digits: String = trimmed.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 4 {
        let year = &digits[..4];
        if let Ok(n) = year.parse::<u16>()
            && (1900..=2100).contains(&n)
        {
            return Some(year.to_string());
        }
    }
    None
}

fn extract_doi(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut pos = 0;
    while let Some(rel) = find_subslice(&bytes[pos..], b"10.") {
        let start = pos + rel;
        let rest = &text[start + 3..];
        let prefix_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if (4..=9).contains(&prefix_len) && rest.as_bytes().get(prefix_len) == Some(&b'/') {
            let suffix = &rest[prefix_len + 1..];
            let suffix_len = suffix
                .bytes()
                .take_while(|b| {
                    b.is_ascii_graphic() && !matches!(b, b'<' | b'>' | b'"' | b')' | b']' | b'\\')
                })
                .count();
            if suffix_len >= 3 {
                let doi = text[start..start + 3 + prefix_len + 1 + suffix_len]
                    .trim_end_matches(['.', ',', ';']);
                return Some(doi.to_string());
            }
        }
        pos = start + 3;
    }
    None
}

fn extract_arxiv(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let idx = lower.find("arxiv:")?;
    let rest = &text[idx + 6..];
    let id: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | 'v' | 'V'))
        .collect();
    if id.len() >= 9 && id.as_bytes().get(4) == Some(&b'.') {
        Some(id)
    } else {
        None
    }
}

pub(super) fn year_from_arxiv_id(id: &str) -> Option<String> {
    if id.len() >= 9
        && id.as_bytes().get(4) == Some(&b'.')
        && id[..4].bytes().all(|b| b.is_ascii_digit())
    {
        let yy: u16 = id[..2].parse().ok()?;
        let mm: u16 = id[2..4].parse().ok()?;
        if (1..=12).contains(&mm) {
            let year = if yy >= 90 { 1900 + yy } else { 2000 + yy };
            return Some(year.to_string());
        }
    }
    None
}
