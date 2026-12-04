//! Spaced synthesis scheduling, PDF highlight candidates, and daily activity footer helpers.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

use crate::pdf::PdfAnnotationKind;
use crate::state::AppState;
use crate::types::FileEntry;
use crate::vault::is_markdown_path;

use super::{
    MAX_SUMMARY_CHARS, MAX_SYNTHESIS_ITEMS, is_valid_iso_date, truncate_chars, wikilink_target,
};

#[derive(Debug, Clone)]
pub(super) struct BriefHistoryEntry {
    pub(super) reviews: u32,
    pub(super) last_shown_date: String,
}

#[derive(Debug, Default)]
pub(super) struct DailyActivity {
    pub(super) notes_edited: BTreeSet<String>,
    pub(super) pdfs_read: BTreeSet<String>,
}

impl DailyActivity {
    pub(super) fn is_empty(&self) -> bool {
        self.notes_edited.is_empty() && self.pdfs_read.is_empty()
    }
}

/// Scan prior `daily/YYYY-MM-DD.md` notes (`stem < target_date`) in chronological
/// order and record how many times each synthesis item was surfaced and when.
pub(super) fn collect_brief_history(
    vault_root: &Path,
    entries: &[FileEntry],
    target_date: &str,
) -> HashMap<String, BriefHistoryEntry> {
    let mut prior_dailies: Vec<(&str, &str)> = entries
        .iter()
        .filter(|e| !e.is_dir && e.path.starts_with("daily/"))
        .filter_map(|e| {
            let p = Path::new(&e.path);
            if !is_markdown_path(p) {
                return None;
            }
            let stem = p.file_stem()?.to_str()?;
            (is_valid_iso_date(stem) && stem < target_date).then_some((stem, e.path.as_str()))
        })
        .collect();
    prior_dailies.sort_by(|a, b| a.0.cmp(b.0));

    let mut history: HashMap<String, BriefHistoryEntry> = HashMap::new();
    for (day, rel_path) in prior_dailies {
        let Ok(text) = fs::read_to_string(vault_root.join(rel_path)) else {
            continue;
        };
        for item in extract_brief_bullets(&text) {
            let entry = history.entry(item).or_insert_with(|| BriefHistoryEntry {
                reviews: 0,
                last_shown_date: String::new(),
            });
            entry.reviews += 1;
            entry.last_shown_date = day.to_string();
        }
    }
    history
}

fn extract_brief_bullets(text: &str) -> Vec<String> {
    let mut in_brief = false;
    let mut bullets = Vec::new();
    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed == "## Synthesis Brief" {
            in_brief = true;
            continue;
        }
        if in_brief && trimmed.starts_with("## ") {
            break;
        }
        if in_brief && trimmed.starts_with("- ") && !trimmed.starts_with("- **Study Log**:") {
            bullets.push(trimmed.to_string());
        }
    }
    bullets
}

/// Select up to `MAX_SYNTHESIS_ITEMS` due items using expanding intervals (`2, 4, 8, 16, 32` days).
pub(super) fn select_due_synthesis_items(
    candidates: Vec<String>,
    history: &HashMap<String, BriefHistoryEntry>,
    target_date: &str,
) -> Vec<String> {
    #[derive(Eq, PartialEq)]
    struct DueCandidate {
        bucket: u8,
        neg_overdue: i64,
        order_idx: usize,
        line: String,
    }

    let mut due = Vec::new();
    for (order_idx, line) in candidates.into_iter().enumerate() {
        match history.get(&line) {
            None => due.push(DueCandidate {
                bucket: 1,
                neg_overdue: 0,
                order_idx,
                line,
            }),
            Some(prev) => {
                let interval = 1_i64 << prev.reviews.clamp(1, 5);
                if let Some(days_since) = days_between(&prev.last_shown_date, target_date)
                    && days_since >= interval
                {
                    due.push(DueCandidate {
                        bucket: 0,
                        neg_overdue: -(days_since - interval),
                        order_idx,
                        line,
                    });
                }
            }
        }
    }

    due.sort_by(|a, b| {
        a.bucket
            .cmp(&b.bucket)
            .then_with(|| a.neg_overdue.cmp(&b.neg_overdue))
            .then_with(|| a.order_idx.cmp(&b.order_idx))
    });

    due.into_iter()
        .take(MAX_SYNTHESIS_ITEMS)
        .map(|d| d.line)
        .collect()
}

/// Format saved PDF highlights/notes as clickable `pdf://` synthesis candidates.
pub(super) fn collect_pdf_highlight_candidates(state: &AppState, vault_root: &Path) -> Vec<String> {
    let Ok(annotations) = state.list_vault_pdf_annotations() else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for ann in annotations {
        if !vault_root.join(&ann.rel_path).is_file() {
            continue;
        }
        let selected = ann.selected_text.trim();
        let note = ann.note.as_deref().map(str::trim).unwrap_or("");
        if ann.kind == PdfAnnotationKind::Ink && selected.is_empty() && note.is_empty() {
            continue;
        }
        let summary_raw = match (selected.is_empty(), note.is_empty()) {
            (false, true) => selected.to_string(),
            (true, false) => note.to_string(),
            (false, false) => format!("{selected} — {note}"),
            (true, true) => continue,
        };
        let summary = truncate_chars(&summary_raw, MAX_SUMMARY_CHARS);
        let stem: String = Path::new(&ann.rel_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&ann.rel_path)
            .chars()
            .filter(|c| !matches!(c, '[' | ']'))
            .collect();
        let page_num = ann.page_index + 1;
        let encoded = encode_pdf_link_target(&ann.rel_path);
        items.push(format!(
            "- **Highlight** in [{stem} p.{page_num}](pdf://{encoded}?page={page_num}&annotation={}): {summary}",
            ann.annotation_id
        ));
    }
    items
}

fn encode_pdf_link_target(path: &str) -> String {
    path.replace('%', "%25")
        .replace('?', "%3F")
        .replace('&', "%26")
        .replace('#', "%23")
        .replace(' ', "%20")
        .replace('(', "%28")
        .replace(')', "%29")
        .replace('<', "%3C")
        .replace('>', "%3E")
}

/// Collect notes edited and PDFs read/annotated on `date` (`YYYY-MM-DD`).
pub(super) fn collect_daily_activity(
    state: &AppState,
    vault_root: &Path,
    entries: &[FileEntry],
    date: &str,
) -> DailyActivity {
    let mut activity = DailyActivity::default();
    let self_daily = format!("daily/{date}.md");

    for entry in entries {
        if entry.is_dir || entry.path == self_daily {
            continue;
        }
        if is_markdown_path(Path::new(&entry.path))
            && let Ok(meta) = fs::metadata(vault_root.join(&entry.path))
            && let Ok(modified) = meta.modified()
            && let Ok(dur) = modified.duration_since(UNIX_EPOCH)
            && epoch_secs_to_iso_date(dur.as_secs() as i64) == date
        {
            activity.notes_edited.insert(entry.path.clone());
        }
    }

    if let Ok(docs) = state.list_vault_pdf_documents_activity() {
        for (rel_path, updated_at) in docs {
            if epoch_secs_to_iso_date(updated_at) == date && vault_root.join(&rel_path).is_file() {
                activity.pdfs_read.insert(rel_path);
            }
        }
    }

    if let Ok(anns) = state.list_vault_pdf_annotations() {
        for ann in anns {
            if epoch_secs_to_iso_date(ann.updated_at) == date
                && vault_root.join(&ann.rel_path).is_file()
            {
                activity.pdfs_read.insert(ann.rel_path);
            }
        }
    }

    if let Ok(sessions) = crate::tracker::get_sessions(state) {
        for session in sessions {
            if session.date.get(..10) != Some(date) {
                continue;
            }
            let Some(ref notes) = session.notes else {
                continue;
            };
            record_session_documents(notes, entries, &self_daily, &mut activity);
        }
    }

    activity
}

fn record_session_documents(
    notes: &str,
    entries: &[FileEntry],
    self_daily: &str,
    activity: &mut DailyActivity,
) {
    for part in notes.split('·').map(str::trim) {
        if part.is_empty() {
            continue;
        }
        let doc_hint = part
            .split(" p. ")
            .next()
            .unwrap_or(part)
            .split(',')
            .next()
            .unwrap_or(part)
            .trim();
        if doc_hint.is_empty() {
            continue;
        }
        for entry in entries {
            if entry.is_dir || entry.path == self_daily {
                continue;
            }
            let file_name = Path::new(&entry.path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("");
            if entry.path != doc_hint && file_name != doc_hint {
                continue;
            }
            if is_markdown_path(Path::new(&entry.path)) {
                activity.notes_edited.insert(entry.path.clone());
            } else if entry.path.to_ascii_lowercase().ends_with(".pdf") {
                activity.pdfs_read.insert(entry.path.clone());
            }
        }
    }
}

pub(super) fn format_activity_footer(activity: &DailyActivity) -> Option<String> {
    if activity.is_empty() {
        return None;
    }
    let mut out = String::from("## Activity\n");
    if !activity.notes_edited.is_empty() {
        let links: Vec<String> = activity
            .notes_edited
            .iter()
            .map(|rel| {
                let target = wikilink_target(rel);
                let stem = Path::new(rel)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(rel);
                format!("[[{target}|{stem}]]")
            })
            .collect();
        out.push_str(&format!("- **Notes edited**: {}\n", links.join(", ")));
    }
    if !activity.pdfs_read.is_empty() {
        let links: Vec<String> = activity
            .pdfs_read
            .iter()
            .map(|rel| {
                let name = Path::new(rel)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(rel);
                format!("[[{rel}|{name}]]")
            })
            .collect();
        out.push_str(&format!("- **PDFs read**: {}\n", links.join(", ")));
    }
    Some(out)
}

/// Replace an existing `## Activity` section's managed lines or append it after `## Notes`.
/// Preserves any user prose written before or after the managed activity bullets, and
/// returns `None` when the file has neither `## Notes` nor `## Activity`.
pub(super) fn upsert_activity_section(existing: &str, footer: &str) -> Option<String> {
    let footer_trimmed = footer.trim_end();
    if let Some((start, end)) = find_activity_block_range(existing) {
        let before = existing[..start].trim_end();
        let after = existing[end..].trim_start_matches('\n');
        let mut updated = String::new();
        if !before.is_empty() {
            updated.push_str(before);
            updated.push_str("\n\n");
        }
        updated.push_str(footer_trimmed);
        updated.push('\n');
        if !after.is_empty() {
            updated.push('\n');
            updated.push_str(after);
        }
        return Some(updated);
    }

    if find_section_range(existing, "## Notes").is_some() {
        let base = existing.trim_end();
        return Some(format!("{base}\n\n{footer_trimmed}\n"));
    }

    None
}

fn find_activity_block_range(text: &str) -> Option<(usize, usize)> {
    let mut offset = 0usize;
    let mut start = None;
    let mut block_end = 0usize;
    for raw in text.split_inclusive('\n') {
        let trimmed = raw.trim_end_matches(['\r', '\n']).trim();
        let next_offset = offset + raw.len();
        if start.is_none() {
            if trimmed == "## Activity" {
                start = Some(offset);
                block_end = next_offset;
            }
        } else if trimmed.starts_with("- **Notes edited**:")
            || trimmed.starts_with("- **PDFs read**:")
            || trimmed.is_empty()
        {
            block_end = next_offset;
        } else {
            break;
        }
        offset = next_offset;
    }
    start.map(|s| (s, block_end))
}

fn find_section_range(text: &str, heading: &str) -> Option<(usize, usize)> {
    let mut offset = 0usize;
    let mut start = None;
    for raw in text.split_inclusive('\n') {
        let trimmed = raw.trim_end_matches(['\r', '\n']).trim();
        if start.is_none() {
            if trimmed == heading {
                start = Some(offset);
            }
        } else if trimmed.starts_with("## ") {
            return start.map(|s| (s, offset));
        }
        offset += raw.len();
    }
    start.map(|s| (s, text.len()))
}

fn parse_iso_ymd(date: &str) -> Option<(i64, i64, i64)> {
    if !is_valid_iso_date(date) {
        return None;
    }
    let y: i64 = date[0..4].parse().ok()?;
    let m: i64 = date[5..7].parse().ok()?;
    let d: i64 = date[8..10].parse().ok()?;
    Some((y, m, d))
}

pub(super) fn days_between(from: &str, to: &str) -> Option<i64> {
    let (fy, fm, fd) = parse_iso_ymd(from)?;
    let (ty, tm, td) = parse_iso_ymd(to)?;
    Some(civil_to_days(ty, tm, td) - civil_to_days(fy, fm, fd))
}

fn civil_to_days(year: i64, month: i64, day: i64) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub(super) fn epoch_secs_to_iso_date(secs: i64) -> String {
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}
