//! Checkpointed note history (`note_snapshots`, deduplicated by content hash
//! with exponential retention) merged with read-only `git log --follow` commits.

use std::collections::HashSet;
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::state::AppState;

/// Minimum elapsed seconds between automatic idle-delta checkpoints.
pub const IDLE_CHECKPOINT_INTERVAL_SECS: i64 = 5 * 60;

/// Maximum snapshots retained per note after pruning.
const MAX_SNAPSHOTS_PER_NOTE: usize = 120;

const DAY_SECS: i64 = 24 * 60 * 60;
const HOUR_SECS: i64 = 60 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CheckpointReason {
    Open,
    ManualSave,
    Close,
    IdleDelta,
}

impl CheckpointReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::ManualSave => "save",
            Self::Close => "close",
            Self::IdleDelta => "idle",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistorySource {
    Snapshot(i64),
    GitCommit(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub source: HistorySource,
    pub timestamp: i64,
    pub label: String,
    pub byte_len: usize,
}

fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Record a semantic checkpoint for `rel_path` in `note_snapshots`.
///
/// Deduplicates against the most recent snapshot's `content_hash`, throttles
/// `IdleDelta` to `>= 5 min`, and applies exponential retention pruning.
/// Returns `Ok(true)` if a new snapshot row was inserted.
pub fn record_checkpoint(
    state: &AppState,
    rel_path: &str,
    content: &str,
    reason: CheckpointReason,
) -> Result<bool, String> {
    record_checkpoint_at(state, rel_path, content, reason, now_unix_secs())
}

pub(crate) fn record_checkpoint_at(
    state: &AppState,
    rel_path: &str,
    content: &str,
    reason: CheckpointReason,
    now: i64,
) -> Result<bool, String> {
    let scope = {
        let guard = state.vault_root.lock().map_err(|e| e.to_string())?;
        let Some(root) = guard.as_ref() else {
            return Ok(false);
        };
        AppState::pdf_scope_prefix_for_root(root)
    };
    let hash = format!("{:016x}", crate::vault::content_hash(content));

    let db = state.db.lock().map_err(|e| e.to_string())?;
    let latest: Option<(String, i64)> = db
        .query_row(
            "SELECT content_hash, created_at FROM note_snapshots
             WHERE vault_scope = ?1 AND rel_path = ?2
             ORDER BY created_at DESC, id DESC LIMIT 1",
            rusqlite::params![scope, rel_path],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok();

    if let Some((prev_hash, prev_at)) = latest {
        if prev_hash == hash {
            return Ok(false);
        }
        if reason == CheckpointReason::IdleDelta && now - prev_at < IDLE_CHECKPOINT_INTERVAL_SECS {
            return Ok(false);
        }
    }

    db.execute(
        "INSERT INTO note_snapshots (vault_scope, rel_path, content_hash, reason, created_at, content)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![scope, rel_path, hash, reason.as_str(), now, content],
    )
    .map_err(|e| e.to_string())?;

    prune_snapshots(&db, &scope, rel_path, now)?;
    Ok(true)
}

/// Exponential retention: keep all from last 24h, 1/hour for 7 days, 1/day for
/// 30 days, and cap total per note at `MAX_SNAPSHOTS_PER_NOTE`.
fn prune_snapshots(
    db: &rusqlite::Connection,
    scope: &str,
    rel_path: &str,
    now: i64,
) -> Result<(), String> {
    let mut stmt = db
        .prepare(
            "SELECT id, created_at FROM note_snapshots
             WHERE vault_scope = ?1 AND rel_path = ?2
             ORDER BY created_at DESC, id DESC",
        )
        .map_err(|e| e.to_string())?;
    let rows: Vec<(i64, i64)> = stmt
        .query_map(rusqlite::params![scope, rel_path], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    drop(stmt);

    let mut kept = 0usize;
    let mut seen_hours: HashSet<i64> = HashSet::new();
    let mut seen_days: HashSet<i64> = HashSet::new();
    let mut to_delete: Vec<i64> = Vec::new();

    for (id, ts) in rows {
        let age = now.saturating_sub(ts);
        let keep = if kept >= MAX_SNAPSHOTS_PER_NOTE || age > 30 * DAY_SECS {
            false
        } else if age <= DAY_SECS {
            true
        } else if age <= 7 * DAY_SECS {
            seen_hours.insert(ts / HOUR_SECS)
        } else {
            seen_days.insert(ts / DAY_SECS)
        };
        if keep {
            kept += 1;
        } else {
            to_delete.push(id);
        }
    }

    for id in to_delete {
        let _ = db.execute("DELETE FROM note_snapshots WHERE id = ?1", [id]);
    }
    Ok(())
}

/// Combined scrubbable history for `rel_path`: local `note_snapshots` merged
/// with read-only `git log --follow` commits when the vault is a Git repo.
pub fn list_note_history(state: &AppState, rel_path: &str) -> Vec<HistoryEntry> {
    let root = {
        let Ok(guard) = state.vault_root.lock() else {
            return Vec::new();
        };
        let Some(root) = guard.as_ref() else {
            return Vec::new();
        };
        root.clone()
    };
    let scope = AppState::pdf_scope_prefix_for_root(&root);
    let mut entries = Vec::new();

    if let Ok(db) = state.db.lock()
        && let Ok(mut stmt) = db.prepare(
            "SELECT id, reason, created_at, length(content) FROM note_snapshots
             WHERE vault_scope = ?1 AND rel_path = ?2
             ORDER BY created_at DESC, id DESC",
        )
        && let Ok(rows) = stmt.query_map(rusqlite::params![scope, rel_path], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })
    {
        for (id, reason, ts, len) in rows.flatten() {
            entries.push(HistoryEntry {
                source: HistorySource::Snapshot(id),
                timestamp: ts,
                label: format!("Checkpoint ({reason})"),
                byte_len: usize::try_from(len).unwrap_or(0),
            });
        }
    }

    entries.extend(git_log_entries(&root, rel_path));
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.timestamp));
    entries
}

/// Load the full text of a historical revision (either a local snapshot or a
/// read-only Git commit).
pub fn load_history_content(
    state: &AppState,
    rel_path: &str,
    source: &HistorySource,
) -> Result<String, String> {
    match source {
        HistorySource::Snapshot(id) => {
            let db = state.db.lock().map_err(|e| e.to_string())?;
            db.query_row(
                "SELECT content FROM note_snapshots WHERE id = ?1",
                [id],
                |row| row.get::<_, String>(0),
            )
            .map_err(|e| format!("Snapshot not found: {e}"))
        }
        HistorySource::GitCommit(sha) => {
            let root = {
                let guard = state.vault_root.lock().map_err(|e| e.to_string())?;
                guard
                    .as_ref()
                    .ok_or_else(|| "No vault open".to_string())?
                    .clone()
            };
            git_show_file(&root, sha, rel_path)
        }
    }
}

fn git_log_entries(root: &Path, rel_path: &str) -> Vec<HistoryEntry> {
    let output = Command::new("git")
        .current_dir(root)
        .args([
            "log",
            "--follow",
            "--max-count=30",
            "--format=%H\x1f%ct\x1f%s",
            "--",
            rel_path,
        ])
        .output();
    let Ok(out) = output else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\x1f');
            let sha = parts.next()?.trim();
            let ts: i64 = parts.next()?.trim().parse().ok()?;
            let subject = parts.next().unwrap_or("").trim();
            if sha.len() < 7 {
                return None;
            }
            let short = &sha[..7];
            Some(HistoryEntry {
                source: HistorySource::GitCommit(sha.to_string()),
                timestamp: ts,
                label: format!("git {short}: {subject}"),
                byte_len: 0,
            })
        })
        .collect()
}

fn git_show_file(root: &Path, sha: &str, rel_path: &str) -> Result<String, String> {
    if !sha.chars().all(|c| c.is_ascii_hexdigit()) || sha.len() < 7 {
        return Err("Invalid git commit hash".to_string());
    }
    let spec = format!("{sha}:{rel_path}");
    let out = Command::new("git")
        .current_dir(root)
        .args(["show", &spec])
        .output()
        .map_err(|e| format!("Failed to run git show: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    String::from_utf8(out.stdout).map_err(|e| format!("Commit content is not UTF-8: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoints_deduplicate_throttle_idle_and_prune_exponentially() {
        let state = AppState::new_in_memory();
        *state.vault_root.lock().unwrap() = Some(std::path::PathBuf::from("/tmp/hist-vault"));

        let base = 1_700_000_000i64;
        assert!(
            record_checkpoint_at(&state, "Note.md", "v1", CheckpointReason::Open, base).unwrap()
        );
        // Identical content is deduplicated.
        assert!(
            !record_checkpoint_at(
                &state,
                "Note.md",
                "v1",
                CheckpointReason::ManualSave,
                base + 10
            )
            .unwrap()
        );
        // Idle delta within 5 minutes is throttled.
        assert!(
            !record_checkpoint_at(
                &state,
                "Note.md",
                "v2",
                CheckpointReason::IdleDelta,
                base + 60
            )
            .unwrap()
        );
        // Idle delta after 5 minutes succeeds.
        assert!(
            record_checkpoint_at(
                &state,
                "Note.md",
                "v2",
                CheckpointReason::IdleDelta,
                base + 301
            )
            .unwrap()
        );

        // Two snapshots in the same hour 3 days ago: pruning keeps only the newest in that hour.
        let three_days_ago = base - 3 * DAY_SECS;
        assert!(
            record_checkpoint_at(
                &state,
                "Note.md",
                "old-a",
                CheckpointReason::ManualSave,
                three_days_ago
            )
            .unwrap()
        );
        assert!(
            record_checkpoint_at(
                &state,
                "Note.md",
                "old-b",
                CheckpointReason::ManualSave,
                three_days_ago + 30
            )
            .unwrap()
        );
        // Trigger prune at `base + 400`.
        assert!(
            record_checkpoint_at(
                &state,
                "Note.md",
                "v3",
                CheckpointReason::ManualSave,
                base + 400
            )
            .unwrap()
        );

        let list = list_note_history(&state, "Note.md");
        // v3, v2, v1 (all within 24h) + 1 of the two 3-day-old same-hour snapshots = 4.
        assert_eq!(list.len(), 4, "{list:?}");
        let latest_text = load_history_content(&state, "Note.md", &list[0].source).unwrap();
        assert_eq!(latest_text, "v3");
    }
}
