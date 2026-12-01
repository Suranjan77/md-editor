//! PDF document metadata extraction (`Title`, `Author`, and publication year).

use super::*;

/// Bibliographic metadata extracted from a PDF's document info dictionary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PdfDocMetadata {
    pub title: Option<String>,
    pub author: Option<String>,
    pub year: Option<String>,
}

/// Extract title, author, and 4-digit year from `doc.metadata()`.
pub(super) fn extract_document_metadata(doc: &PdfDocument<'_>) -> PdfDocMetadata {
    let meta = doc.metadata();

    let title = meta
        .get(PdfDocumentMetadataTagType::Title)
        .and_then(|tag| clean_title(tag.value()));

    let author = meta
        .get(PdfDocumentMetadataTagType::Author)
        .and_then(|tag| clean_author(tag.value()));

    let year = meta
        .get(PdfDocumentMetadataTagType::CreationDate)
        .and_then(|tag| extract_pdf_year(tag.value()))
        .or_else(|| {
            meta.get(PdfDocumentMetadataTagType::ModificationDate)
                .and_then(|tag| extract_pdf_year(tag.value()))
        });

    PdfDocMetadata {
        title,
        author,
        year,
    }
}

fn clean_title(raw: &str) -> Option<String> {
    let normalized = collapse_ws(raw);
    if normalized.is_empty() {
        return None;
    }
    let lower = normalized.to_ascii_lowercase();
    if lower == "untitled" || lower == "untitled document" || lower.ends_with(".pdf") {
        return None;
    }
    Some(normalized)
}

fn clean_author(raw: &str) -> Option<String> {
    let normalized = collapse_ws(raw);
    if normalized.is_empty() {
        return None;
    }
    let lower = normalized.to_ascii_lowercase();
    if lower == "unknown" || lower == "anonymous" {
        return None;
    }
    Some(normalized)
}

fn collapse_ws(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Parse a 4-digit year (`1000..=2999`) from PDF date strings like `D:20210514...` or `2021-05-14`.
pub(super) fn extract_pdf_year(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let trimmed = trimmed
        .strip_prefix("D:")
        .or_else(|| trimmed.strip_prefix("d:"))
        .unwrap_or(trimmed);
    let chars: Vec<char> = trimmed.chars().collect();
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
