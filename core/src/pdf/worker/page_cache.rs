//! Bounded LRU and file-stamp helpers for the PDFium worker's document cache.

use super::super::*;

/// Maximum number of parsed `PdfDocument` handles retained by the worker so
/// switching between open PDF tabs does not re-parse documents.
pub(crate) const DOC_CACHE_CAPACITY: usize = 3;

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
