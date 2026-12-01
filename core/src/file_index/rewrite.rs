//! Rename support: rewrite wikilinks that resolve to a moved note so they point at its new path.

use std::path::{Path, PathBuf};

use super::{FileIndex, WIKILINK_RE, code_spans, resolve_wikilink_target};

/// Rewrite every wikilink in `content` whose target resolves to `old_abs` so it
/// instead points at `new_rel` (a vault-relative path **without** extension),
/// preserving any `#anchor` and `|alias`. Returns `Some(new_content)` when at
/// least one link changed, or `None` when nothing matched.
///
/// Used by rename to keep backlinks intact when a note is renamed or moved.
pub fn rewrite_links_to(
    content: &str,
    vault_root: &Path,
    file_path: &Path,
    old_abs: &Path,
    new_rel: &str,
) -> Option<String> {
    rewrite_links_resolved(content, old_abs, new_rel, |target| {
        resolve_wikilink_target(target, vault_root, file_path)
    })
}

impl FileIndex {
    /// [`rewrite_links_to`], resolving each link the way the index does
    /// (exact path, then shortest matching basename) — so a bare `[[B]]` that
    /// the index counts as a backlink to `notes/B.md` is rewritten too.
    pub fn rewrite_links_to(
        &self,
        content: &str,
        file_path: &Path,
        old_abs: &Path,
        new_rel: &str,
    ) -> Option<String> {
        rewrite_links_resolved(content, old_abs, new_rel, |target| {
            self.resolve_link(target, file_path)
        })
    }
}

fn rewrite_links_resolved(
    content: &str,
    old_abs: &Path,
    new_rel: &str,
    resolve: impl Fn(&str) -> Option<PathBuf>,
) -> Option<String> {
    let mut changed = false;
    let code = code_spans::code_ranges(content);
    let result = WIKILINK_RE.replace_all(content, |caps: &regex::Captures| {
        let whole = caps.get(0).map(|m| m.as_str()).unwrap_or("");
        let target = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        if code_spans::in_code(&code, caps.get(0).map_or(0, |m| m.start())) {
            return whole.to_string();
        }
        match resolve(target) {
            Some(resolved)
                if resolved == *old_abs
                    || (crate::vault::is_markdown_path(&resolved)
                        && resolved.with_extension("markdown") == *old_abs) =>
            {
                changed = true;
                let trimmed = target.trim();
                // Keep the `#anchor` (from the target group) and `|alias`
                // (which lives outside group 1, in the full match).
                let anchor = trimmed.find('#').map(|i| &trimmed[i..]).unwrap_or("");
                let inner = &whole[2..whole.len().saturating_sub(2)];
                let alias = inner.find('|').map(|i| &inner[i..]).unwrap_or("");
                format!("[[{new_rel}{anchor}{alias}]]")
            }
            _ => whole.to_string(),
        }
    });
    if changed {
        Some(result.into_owned())
    } else {
        None
    }
}
