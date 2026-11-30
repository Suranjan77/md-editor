//! Document/page cache helpers and single-page text search for the PDFium worker.

use super::super::*;

/// Maximum number of parsed `PdfDocument` handles retained by the worker so
/// switching between open PDF tabs does not re-parse documents.
pub(crate) const DOC_CACHE_CAPACITY: usize = 3;

/// Maximum number of extracted `PdfPageText` pages retained in the worker's
/// in-memory LRU cache (invalidated by `FileStamp` on file change).
pub(crate) const PAGE_TEXT_CACHE_CAPACITY: usize = 64;

/// Bounded, `FileStamp`-validated LRU cache of extracted [`PdfPageText`] inside
/// the PDFium worker. Avoids re-running PDFium text extraction on repeat
/// `Ctrl+F` searches, selection hit-tests, and cross-reference previews.
pub(crate) struct PageTextCache {
    capacity: usize,
    entries: VecDeque<PageTextEntry>,
    #[cfg(test)]
    pub(crate) hits: usize,
    #[cfg(test)]
    pub(crate) misses: usize,
}

struct PageTextEntry {
    path: String,
    page_index: u16,
    stamp: FileStamp,
    text: PdfPageText,
}

impl PageTextCache {
    pub(super) fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            entries: VecDeque::with_capacity(cap),
            #[cfg(test)]
            hits: 0,
            #[cfg(test)]
            misses: 0,
        }
    }

    /// Look up `(path, page_index)` if its stored `FileStamp` matches `stamp`.
    /// Promotes hits to the back (MRU) and drops stale-stamp entries.
    pub(super) fn get(
        &mut self,
        path: &str,
        page_index: u16,
        stamp: FileStamp,
    ) -> Option<&PdfPageText> {
        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.path == path && e.page_index == page_index)
        {
            if self.entries[pos].stamp == stamp {
                if let Some(entry) = self.entries.remove(pos) {
                    self.entries.push_back(entry);
                }
                #[cfg(test)]
                {
                    self.hits += 1;
                }
                return self.entries.back().map(|e| &e.text);
            }
            self.entries.remove(pos);
        }
        #[cfg(test)]
        {
            self.misses += 1;
        }
        None
    }

    pub(super) fn insert(
        &mut self,
        path: &str,
        page_index: u16,
        stamp: FileStamp,
        text: PdfPageText,
    ) {
        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.path == path && e.page_index == page_index)
        {
            self.entries.remove(pos);
        }
        while self.entries.len() >= self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back(PageTextEntry {
            path: path.to_string(),
            page_index,
            stamp,
            text,
        });
    }

    pub(super) fn invalidate_path(&mut self, path: &str) {
        self.entries.retain(|e| e.path != path);
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Search an already-extracted [`PdfPageText`] without calling back into PDFium.
pub(super) fn search_cached_page_text(
    page: &PdfPageText,
    re: &regex::Regex,
) -> Vec<PdfSearchMatch> {
    let mut out = Vec::new();
    let total_chars = page.chars.len();
    if total_chars == 0 {
        return out;
    }
    let mut counted = (0usize, 0usize); // (byte offset, char index before it)
    for found in re.find_iter(&page.text) {
        counted.1 += page.text[counted.0..found.start()].chars().count();
        counted.0 = found.start();
        let pos = counted.1;
        let match_len = found.as_str().chars().count();
        if pos >= total_chars || match_len == 0 {
            continue;
        }
        let end = (pos + match_len).min(total_chars);
        let rects = merge_char_rects(&page.chars[pos..end]);
        if rects.is_empty() {
            continue;
        }
        let ctx_start = pos.saturating_sub(48);
        let ctx_end = (ctx_start + match_len + 96).min(total_chars);
        let context = page
            .text_range(ctx_start, ctx_end)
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

/// Merge consecutive character boxes on the same visual line into line-level
/// highlight rectangles.
fn merge_char_rects(chars: &[PdfTextChar]) -> Vec<PdfRect> {
    let mut rects: Vec<PdfRect> = Vec::new();
    for ch in chars {
        if ch.bbox.width <= 0.0 && ch.bbox.height <= 0.0 {
            continue;
        }
        let b = &ch.bbox;
        if let Some(last) = rects.last_mut() {
            let last_mid_y = last.y + last.height * 0.5;
            let b_mid_y = b.y + b.height * 0.5;
            let max_h = last.height.max(b.height).max(1.0);
            let same_line = (last_mid_y - b_mid_y).abs() <= max_h * 0.6;
            if same_line {
                let left = last.x.min(b.x);
                let bottom = last.y.min(b.y);
                let right = (last.x + last.width).max(b.x + b.width);
                let top = (last.y + last.height).max(b.y + b.height);
                last.x = left;
                last.y = bottom;
                last.width = right - left;
                last.height = top - bottom;
                continue;
            }
        }
        rects.push(b.clone());
    }
    rects
}

/// Access or insert an entry in a bounded LRU `VecDeque` (`front` = oldest,
/// `back` = most recently used). Promotes hits to the back and evicts the
/// oldest entry when inserting into a full cache.
pub(crate) fn lru_get_or_insert_with<'c, T, F>(
    cache: &'c mut VecDeque<(String, T)>,
    capacity: usize,
    key: &str,
    load: F,
) -> PdfResult<&'c T>
where
    F: FnOnce() -> PdfResult<T>,
{
    if let Some(pos) = cache.iter().position(|(k, _)| k == key) {
        if let Some(entry) = cache.remove(pos) {
            cache.push_back(entry);
        }
    } else {
        let value = load()?;
        while cache.len() >= capacity.max(1) {
            cache.pop_front();
        }
        cache.push_back((key.to_string(), value));
    }
    cache
        .back()
        .map(|(_, value)| value)
        .ok_or_else(|| PdfError::Other("PDF document was not loaded".to_string()))
}

/// What identifies one version of a file on disk, cheaply.
pub(super) type FileStamp = (u64, Option<std::time::SystemTime>);

pub(super) fn file_stamp(path: &str) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()))
}
