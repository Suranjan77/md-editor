//! Vault-wide tag listing, lookup, and tag-filtered search.

use super::*;
use crate::file_index::tags::{
    find_inline_tag_matches, frontmatter_block, parse_tag_query, tag_matches_query,
};

const SEARCH_LIMIT: usize = 100;

/// List every tag in the vault with its note count, sorted by count
/// descending, then tag ascending.
pub fn list_vault_tags(state: &AppState) -> VaultResult<Vec<(String, usize)>> {
    let index = state.file_index.lock().map_err(|e| e.to_string())?;
    Ok(index.list_tags())
}

/// Vault-relative paths (sorted) of notes containing `tag` or any subtag
/// (`tag/...`). Accepts `"#ml"` or `"ml"`, case-insensitive.
pub fn files_with_tag(state: &AppState, tag: &str) -> VaultResult<Vec<String>> {
    let vault_root = state.vault_root.lock().map_err(|e| e.to_string())?;
    let vault_root = vault_root.as_ref().ok_or(VaultError::NoVault)?;
    let index = state.file_index.lock().map_err(|e| e.to_string())?;
    let mut paths: BTreeSet<String> = BTreeSet::new();
    for abs in index.files_with_tag(tag) {
        paths.insert(path_to_relative_string(&abs, vault_root));
    }
    Ok(paths.into_iter().collect())
}

/// If `query` is a tag query (`#ml`, `#ml/attention`, `tag:ml`), return matching
/// notes and their matching line snippets; otherwise `Ok(None)`.
pub(super) fn search_vault_by_tag(
    state: &AppState,
    query: &str,
) -> VaultResult<Option<crate::types::SearchResults>> {
    let Some(tag_query) = parse_tag_query(query) else {
        return Ok(None);
    };
    let vault_root = {
        let guard = state.vault_root.lock().map_err(|e| e.to_string())?;
        guard.as_ref().ok_or(VaultError::NoVault)?.clone()
    };
    let files = files_with_tag(state, &tag_query)?;
    let truncated = files.len() > SEARCH_LIMIT;
    let mut items = Vec::with_capacity(files.len().min(SEARCH_LIMIT));

    for rel_path in files.into_iter().take(SEARCH_LIMIT) {
        let content = resolve_vault_path_checked(&vault_root, &rel_path)
            .and_then(|abs| read_file(&abs))
            .unwrap_or_default();
        let (line, context) = matching_tag_line(&content, &tag_query);
        items.push(SearchResult {
            path: rel_path,
            line,
            context,
        });
    }

    Ok(Some(crate::types::SearchResults { items, truncated }))
}

fn matching_tag_line(content: &str, tag_query: &str) -> (usize, String) {
    if let Some((byte_idx, _)) = find_inline_tag_matches(content)
        .into_iter()
        .find(|(_, tag)| tag_matches_query(tag, tag_query))
    {
        let line_idx = content[..byte_idx].matches('\n').count();
        let text = content.lines().nth(line_idx).unwrap_or("");
        return (line_idx + 1, tag_excerpt(text));
    }

    if let Some((fm_range, _)) = frontmatter_block(content) {
        let fm_lines: Vec<&str> = content[fm_range].lines().collect();
        if let Some((idx, line)) = fm_lines.iter().enumerate().find(|(_, l)| {
            let lower = l.to_ascii_lowercase();
            lower.trim_start().starts_with("tags:")
                || (lower.trim_start().starts_with('-') && lower.contains(tag_query))
        }) {
            return (idx + 1, tag_excerpt(line));
        }
    }

    let first_line = content.lines().next().unwrap_or("");
    (1, tag_excerpt(first_line))
}

fn tag_excerpt(line: &str) -> String {
    const MAX: usize = 120;
    let flat = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= MAX {
        flat
    } else {
        format!("{}...", flat.chars().take(MAX).collect::<String>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempVault(PathBuf);

    impl TempVault {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "md-editor-vault-tags-test-{}",
                uuid::Uuid::new_v4().simple()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempVault {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn lists_searches_and_reloads_tags_across_warm_startup() {
        let vault = TempVault::new();
        let root = vault.0.to_string_lossy().to_string();
        fs::write(vault.0.join("a.md"), "Body #ML and #ml/attention\n").unwrap();
        fs::write(
            vault.0.join("b.md"),
            "---\ntags: [ml, project]\n---\n\nPlain body without inline hash.\n",
        )
        .unwrap();
        fs::write(vault.0.join("c.md"), "Just #project and `#ML`.\n").unwrap();

        let state = AppState::new_in_memory();
        set_vault_root(&state, &root).unwrap();

        assert_eq!(
            list_vault_tags(&state).unwrap(),
            vec![
                ("ml".to_string(), 2),
                ("project".to_string(), 2),
                ("ml/attention".to_string(), 1),
            ]
        );
        assert_eq!(
            files_with_tag(&state, "#ML").unwrap(),
            vec!["a.md".to_string(), "b.md".to_string()]
        );
        assert_eq!(
            files_with_tag(&state, "ml/attention").unwrap(),
            vec!["a.md".to_string()]
        );

        let search = search_vault(&state, "#ml").unwrap();
        assert_eq!(search.items.len(), 2);
        assert_eq!(search.items[0].path, "a.md");
        assert_eq!(search.items[0].line, 1);
        assert_eq!(search.items[1].path, "b.md");
        assert_eq!(search.items[1].line, 2);

        let tag_prefix_search = search_vault(&state, "tag:ml/attention").unwrap();
        assert_eq!(tag_prefix_search.items.len(), 1);
        assert_eq!(tag_prefix_search.items[0].path, "a.md");

        // Warm reload on the same AppState (unchanged mtimes/sizes hit vault_file_meta cache).
        set_vault_root(&state, &root).unwrap();
        assert_eq!(
            files_with_tag(&state, "ml").unwrap(),
            vec!["a.md".to_string(), "b.md".to_string()]
        );
        assert_eq!(
            list_vault_tags(&state).unwrap(),
            vec![
                ("ml".to_string(), 2),
                ("project".to_string(), 2),
                ("ml/attention".to_string(), 1),
            ]
        );

        // Incremental update and removal.
        save_file(&state, "c.md", "Now #ml/vision\n").unwrap();
        assert_eq!(
            files_with_tag(&state, "ml").unwrap(),
            vec!["a.md".to_string(), "b.md".to_string(), "c.md".to_string()]
        );
        delete_entry(&state, "b.md").unwrap();
        assert_eq!(
            files_with_tag(&state, "ml").unwrap(),
            vec!["a.md".to_string(), "c.md".to_string()]
        );
    }

    #[test]
    fn warm_reload_rereads_legacy_rows_missing_tags_json() {
        let vault = TempVault::new();
        let root = vault.0.to_string_lossy().to_string();
        let note = vault.0.join("legacy.md");
        fs::write(&note, "Legacy note with #ml/cached\n").unwrap();
        let (size, modified_ns) = super::super::indexing::size_and_mtime_ns_for_test(&note);

        let state = AppState::new_in_memory();
        let scope = AppState::pdf_scope_prefix_for_root(&vault.0);
        {
            let db = state.db.lock().unwrap();
            db.execute(
                "INSERT INTO vault_file_meta (scope, path, size, modified_ns, links_json, tags_json)
                 VALUES (?1, 'legacy.md', ?2, ?3, '[]', NULL)",
                rusqlite::params![scope, size, modified_ns],
            )
            .unwrap();
        }
        set_vault_root(&state, &root).unwrap();
        assert_eq!(
            files_with_tag(&state, "ml").unwrap(),
            vec!["legacy.md".to_string()]
        );
    }
}
