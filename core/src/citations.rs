//! BibTeX and vault-PDF citation index (including PDF embedded metadata) for `@` inline autocomplete.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::pdf::PdfDocMetadata;
use crate::state::AppState;
use crate::vault::{
    VaultError, VaultResult, list_all_bib_files, list_all_pdf_files, read_file_capped,
};

mod bibtex;
#[cfg(test)]
mod tests;

pub use bibtex::parse_bibtex;
use bibtex::{extract_year, first_author_surname, format_author_list};

const MAX_BIB_BYTES: u64 = 2 * 1024 * 1024;

/// One citable source from a `.bib` file and/or a vault PDF.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CitationEntry {
    pub key: String,
    pub display: String,
    pub title: String,
    pub author: String,
    pub year: Option<String>,
    pub pdf_path: Option<String>,
}

/// Collect citations from all `.bib` files and `.pdf` files in the active vault.
pub fn collect_vault_citations(state: &AppState) -> VaultResult<Vec<CitationEntry>> {
    let root = {
        let guard = state.vault_root.lock().map_err(|e| e.to_string())?;
        guard.as_ref().ok_or(VaultError::NoVault)?.clone()
    };

    let bib_files = list_all_bib_files(&root)?;
    let mut bibs = Vec::with_capacity(bib_files.len());
    for abs in bib_files {
        let rel = rel_path(&abs, &root);
        if let Ok(text) = read_file_capped(&abs, MAX_BIB_BYTES) {
            bibs.push((rel, text));
        }
    }

    let pdf_files = list_all_pdf_files(&root)?;
    let mut pdfs = Vec::with_capacity(pdf_files.len());
    let mut pdf_metadata = HashMap::new();
    for abs in pdf_files {
        let rel = rel_path(&abs, &root);
        if let Some(ref renderer) = state.pdf_renderer
            && let Ok(meta) = renderer.document_metadata(&abs.to_string_lossy())
        {
            pdf_metadata.insert(rel.clone(), meta);
        }
        pdfs.push(rel);
    }

    Ok(collect_citations_from_vault_with_metadata(
        &bibs,
        &pdfs,
        &pdf_metadata,
    ))
}

fn rel_path(abs: &Path, root: &Path) -> String {
    abs.strip_prefix(root)
        .unwrap_or(abs)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Combine parsed BibTeX entries with vault PDF paths, pairing matches and
/// synthesizing entries for standalone PDFs.
pub fn collect_citations_from_vault(
    bib_texts: &[(String, String)],
    pdf_rel_paths: &[String],
) -> Vec<CitationEntry> {
    collect_citations_from_vault_with_metadata(bib_texts, pdf_rel_paths, &HashMap::new())
}

/// Combine parsed BibTeX entries with vault PDF paths and extracted PDF metadata,
/// pairing matches and synthesizing entries for standalone PDFs.
pub fn collect_citations_from_vault_with_metadata(
    bib_texts: &[(String, String)],
    pdf_rel_paths: &[String],
    pdf_metadata: &HashMap<String, PdfDocMetadata>,
) -> Vec<CitationEntry> {
    let mut entries_by_key: BTreeMap<String, CitationEntry> = BTreeMap::new();
    for (_, text) in bib_texts {
        for entry in parse_bibtex(text) {
            entries_by_key
                .entry(entry.key.to_ascii_lowercase())
                .or_insert(entry);
        }
    }

    let mut matched_pdfs: HashSet<usize> = HashSet::new();
    let mut entries: Vec<CitationEntry> = entries_by_key.into_values().collect();
    let mut used_keys: HashSet<String> =
        entries.iter().map(|e| e.key.to_ascii_lowercase()).collect();

    for entry in &mut entries {
        if let Some((idx, pdf)) =
            find_matching_pdf(entry, pdf_rel_paths, pdf_metadata, &matched_pdfs)
        {
            entry.pdf_path = Some(pdf.to_string());
            matched_pdfs.insert(idx);
        }
    }

    for (idx, pdf) in pdf_rel_paths.iter().enumerate() {
        if !matched_pdfs.contains(&idx) {
            let mut synth = synthesize_pdf_citation(pdf, pdf_metadata.get(pdf));
            synth.key = deduplicate_key(&synth.key, &mut used_keys);
            entries.push(synth);
        }
    }

    entries.sort_by(|a, b| {
        a.display
            .to_ascii_lowercase()
            .cmp(&b.display.to_ascii_lowercase())
            .then_with(|| a.key.to_ascii_lowercase().cmp(&b.key.to_ascii_lowercase()))
    });
    entries
}

fn deduplicate_key(base: &str, used: &mut HashSet<String>) -> String {
    let lower = base.to_ascii_lowercase();
    if used.insert(lower) {
        return base.to_string();
    }
    let mut suffix = 2u32;
    loop {
        let candidate = format!("{base}-{suffix}");
        if used.insert(candidate.to_ascii_lowercase()) {
            return candidate;
        }
        suffix += 1;
    }
}

fn find_matching_pdf<'a>(
    entry: &CitationEntry,
    pdf_paths: &'a [String],
    pdf_metadata: &HashMap<String, PdfDocMetadata>,
    already_matched: &HashSet<usize>,
) -> Option<(usize, &'a str)> {
    let key_lower = entry.key.to_ascii_lowercase();
    for (idx, path) in pdf_paths.iter().enumerate() {
        if already_matched.contains(&idx) {
            continue;
        }
        let stem = Path::new(path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if stem == key_lower {
            return Some((idx, path.as_str()));
        }
    }

    let surname = first_author_surname(&entry.author).to_ascii_lowercase();
    let year = entry.year.as_deref();
    if surname.len() >= 2
        && let Some(year) = year
    {
        for (idx, path) in pdf_paths.iter().enumerate() {
            if already_matched.contains(&idx) {
                continue;
            }
            let stem = Path::new(path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if stem.contains(&surname) && stem.contains(year) {
                return Some((idx, path.as_str()));
            }
            if let Some(meta) = pdf_metadata.get(path) {
                let author_hit = meta
                    .author
                    .as_deref()
                    .is_some_and(|a| a.to_ascii_lowercase().contains(&surname));
                let year_hit = meta.year.as_deref() == Some(year) || stem.contains(year);
                if author_hit && year_hit {
                    return Some((idx, path.as_str()));
                }
            }
        }
    }

    let entry_title = normalize_title(&entry.title);
    if entry_title.len() >= 8 {
        for (idx, path) in pdf_paths.iter().enumerate() {
            if already_matched.contains(&idx) {
                continue;
            }
            if let Some(meta_title) = pdf_metadata
                .get(path)
                .and_then(|m| m.title.as_deref())
                .map(normalize_title)
                && !meta_title.is_empty()
                && meta_title == entry_title
            {
                return Some((idx, path.as_str()));
            }
        }
    }
    None
}

fn normalize_title(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn synthesize_pdf_citation(pdf_path: &str, meta: Option<&PdfDocMetadata>) -> CitationEntry {
    let stem = Path::new(pdf_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(pdf_path)
        .trim();

    let meta_author = meta
        .and_then(|m| m.author.as_deref())
        .map(format_pdf_authors)
        .filter(|s| !s.is_empty());
    let meta_year = meta.and_then(|m| m.year.clone());
    let meta_title = meta.and_then(|m| m.title.clone()).filter(|s| !s.is_empty());

    // Handle "Author - 2017 - Title" convention first.
    let dash_parts: Vec<&str> = stem.split(" - ").map(str::trim).collect();
    if dash_parts.len() >= 2
        && let Some(year) = extract_year(dash_parts[1])
    {
        let author = if dash_parts[0].is_empty() {
            meta_author.unwrap_or_default()
        } else {
            dash_parts[0].to_string()
        };
        let filename_title = if dash_parts.len() >= 3 {
            dash_parts[2..].join(" - ")
        } else {
            String::new()
        };
        let title = if filename_title.is_empty() {
            meta_title.unwrap_or_default()
        } else {
            filename_title
        };
        let display = if author.is_empty() {
            stem.to_string()
        } else {
            format!("{author} ({year})")
        };
        return CitationEntry {
            key: stem.to_string(),
            display,
            title,
            author,
            year: Some(year),
            pdf_path: Some(pdf_path.to_string()),
        };
    }

    let fn_year = extract_year(stem);
    let fn_author = if let Some(ref y) = fn_year
        && let Some(pos) = stem.find(y.as_str())
    {
        let prefix = stem[..pos].trim_matches(|c: char| !c.is_alphabetic());
        if prefix.len() >= 2 && prefix.chars().all(|c| c.is_alphabetic()) {
            capitalize_first(prefix)
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let author = if fn_author.is_empty() {
        meta_author.unwrap_or_default()
    } else {
        fn_author.clone()
    };
    let year = fn_year.or(meta_year);
    let title = meta_title.unwrap_or_else(|| stem.to_string());
    let key = if fn_author.is_empty() && !author.is_empty() {
        citation_key_slug(first_author_surname(&author), year.as_deref())
            .unwrap_or_else(|| stem.to_string())
    } else {
        stem.to_string()
    };

    let display = match (author.is_empty(), &year) {
        (false, Some(y)) => format!("{author} ({y})"),
        (false, None) => author.clone(),
        (true, Some(y)) if title != stem => format!("{title} ({y})"),
        (true, None) if title != stem => title.clone(),
        _ => stem.to_string(),
    };

    CitationEntry {
        key,
        display,
        title,
        author,
        year,
        pdf_path: Some(pdf_path.to_string()),
    }
}

fn format_pdf_authors(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let has_semi = trimmed.contains(';');
    let has_and = trimmed
        .split_whitespace()
        .any(|w| w.eq_ignore_ascii_case("and"));
    let authors: Vec<String> = if has_semi || has_and {
        trimmed
            .split(';')
            .flat_map(split_and_case_insensitive)
            .filter(|s| !s.is_empty())
            .collect()
    } else {
        let comma_parts: Vec<&str> = trimmed
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if comma_parts.len() == 2 && comma_parts[0].split_whitespace().count() == 1 {
            // Single "Surname, Given" entry.
            vec![trimmed.to_string()]
        } else {
            comma_parts.into_iter().map(str::to_string).collect()
        }
    };
    format_author_list(&authors)
}

fn split_and_case_insensitive(raw: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = Vec::new();
    for word in raw.split_whitespace() {
        if word.eq_ignore_ascii_case("and") {
            if !current.is_empty() {
                parts.push(current.join(" "));
                current.clear();
            }
        } else {
            current.push(word);
        }
    }
    if !current.is_empty() {
        parts.push(current.join(" "));
    }
    parts
}

fn citation_key_slug(surname: &str, year: Option<&str>) -> Option<String> {
    let base: String = surname
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if base.is_empty() {
        return None;
    }
    Some(match year {
        Some(y) => format!("{base}{y}"),
        None => base,
    })
}

fn capitalize_first(word: &str) -> String {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = first.to_uppercase().to_string();
    out.push_str(&chars.as_str().to_ascii_lowercase());
    out
}
