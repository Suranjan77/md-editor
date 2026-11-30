//! Editor pane sub-state.
//!
//! Owns the document buffer, its highlighted lines (kept in step with the text
//! incrementally), caret-reveal requests, the buffer revision (used by SearchState to
//! invalidate its match cache), the table of contents, the editor
//! scroll/viewport geometry, and the image/math resource caches used when
//! rendering markdown content.
//!
//! The editing/highlighting methods still live on the shell and read through
//! `self.editor`; moving them here is a sensible follow-up.
//!
//! Final domain in the `MdEditor` decomposition.

mod resources;
use resources::MAX_FAILED_MATH;
#[cfg(test)]
pub(crate) use resources::{image_link_path, render_latex_task};

use std::collections::HashMap;
use std::time::{Duration, Instant};

use iced::Task;
use iced::widget::image::Handle;

use crate::editor::buffer::DocBuffer;
use crate::editor::highlight::Highlighted;
use crate::messages::EditorMessage;
use crate::views;

/// Idle time after the last edit before the document is written to disk.
/// Short enough that the unsaved window is never meaningful, long enough that
/// continuous typing does not write on every keystroke.
pub const AUTOSAVE_DEBOUNCE: Duration = Duration::from_millis(400);

/// How often the autosave subscription checks whether the debounce has
/// elapsed, while there are unwritten edits. Finer than the debounce so the
/// actual write lands close to it rather than up to a full window late.
pub const AUTOSAVE_POLL: Duration = Duration::from_millis(100);

/// How many visited documents keep their buffer (and undo history) parked in
/// memory. Bounds session memory on a large vault.
const MAX_RETAINED_BUFFERS: usize = 32;

pub struct EditorPane {
    pub buffer: DocBuffer,
    /// The buffer's highlighted lines, always in step with its text.
    pub highlight: Highlighted,

    /// Bumped on every text change; read by SearchState to invalidate its
    /// in-document match cache.
    pub buffer_revision: u64,

    pub toc_visible: bool,
    pub toc_entries: Vec<views::toc::TocEntry>,
    /// True when `toc_entries` were synthesized from PDF page text (no embedded
    /// bookmarks), so the UI can flag the outline as generated/heuristic.
    pub toc_is_synthetic: bool,

    pub scroll_y: f32,
    pub viewport_width: f32,
    pub viewport_height: f32,
    /// Bumped to ask the editor widget where the caret is, so it can be
    /// scrolled into view; see [`crate::editor::renderer::CaretView`].
    pub reveal_request: u64,
    /// The request not yet answered, and how it wants the caret shown.
    reveal_pending: Option<(u64, crate::editor::renderer::Reveal)>,
    /// Where the caret was last reported, for anchoring the completion popup.
    pub caret_view: Option<crate::editor::renderer::CaretView>,
    /// The open `[[` / `/` completion, if any.
    pub completion: Option<crate::autocomplete::Completion>,

    pub image_cache: HashMap<String, (Handle, f32, f32)>,
    /// Bumped whenever `image_cache` changes, so a refreshed image of a new
    /// size re-lays out its line even when the cache's length is unchanged.
    images_revision: u64,
    /// Images being decoded off the UI thread, and those that failed (missing,
    /// unreadable) — neither is tried again on every keystroke. Absolute paths.
    pending_images: std::collections::HashSet<std::path::PathBuf>,
    failed_images: std::collections::HashSet<std::path::PathBuf>,
    /// The same for `pdf://…&crop=` images, by link text.
    pending_crops: std::collections::HashSet<String>,
    failed_crops: std::collections::HashSet<String>,
    /// Images (by link text) whose file changed: decoded again, shown as they
    /// were until the new picture arrives, so a note does not flicker while a
    /// sketch it shows autosaves.
    stale_images: std::collections::HashSet<String>,
    /// `pdf://…&crop=` link keys whose underlying PDF changed on disk; the
    /// editor overlays an amber **Drift** badge so the user can re-crop.
    pub drifted_crops: std::collections::HashSet<String>,
    pub math_cache: std::sync::Arc<crate::editor::renderer::MathCache>,
    /// `(TeX, is_block)` being rendered, and those that failed to parse:
    /// rendered once, not once per keystroke or per repeat in the note.
    pending_math: std::collections::HashSet<(String, bool)>,
    failed_math: std::collections::HashSet<(String, bool)>,
    /// Display scale the current math_cache contents were rasterized for.
    pub(crate) math_scale_factor: f32,

    /// Buffers for documents visited earlier in this session, keyed by
    /// vault-relative path, each with the scroll offset it was left at.
    /// Switching files parks the outgoing buffer here rather than dropping it,
    /// so its undo history, cursor, and reading position all survive a round
    /// trip back to the file.
    retained: HashMap<String, (DocBuffer, f32)>,
    /// Recency order for `retained`, least recent first.
    retained_order: Vec<String>,

    /// When the buffer last changed with edits still unwritten. The autosave
    /// subscription is armed while this is set.
    pub autosave_pending_since: Option<Instant>,

    /// [`md_editor_core::vault::content_hash`] of the open note as last read
    /// from or written to disk. A save that finds different text on disk
    /// keeps that version as a conflict copy instead of overwriting it.
    pub disk_hash: Option<u64>,
}

impl EditorPane {
    pub fn new() -> Self {
        Self {
            buffer: DocBuffer::new(),
            highlight: Highlighted::default(),
            buffer_revision: 0,
            toc_visible: false,
            toc_entries: Vec::new(),
            toc_is_synthetic: false,
            scroll_y: 0.0,
            viewport_width: 900.0,
            viewport_height: 720.0,
            reveal_request: 0,
            reveal_pending: None,
            caret_view: None,
            completion: None,
            image_cache: HashMap::new(),
            images_revision: 0,
            pending_images: Default::default(),
            failed_images: Default::default(),
            pending_crops: Default::default(),
            failed_crops: Default::default(),
            stale_images: Default::default(),
            drifted_crops: Default::default(),
            math_cache: std::sync::Arc::new(HashMap::new()),
            pending_math: Default::default(),
            failed_math: Default::default(),
            math_scale_factor: 1.0,
            retained: HashMap::new(),
            retained_order: Vec::new(),
            autosave_pending_since: None,
            disk_hash: None,
        }
    }

    // ── Retained buffers ─────────────────────────────────────────────

    /// Names what the editor widget lays out — the highlighted lines and the
    /// images and equations they show; see
    /// [`crate::editor::renderer::Editor::layout_revision`]. Images and
    /// equations are only ever added, or all dropped when the display scale
    /// changes, so their counts and that scale identify them.
    pub fn layout_revision(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (
            self.highlight.revision(),
            self.image_cache.len(),
            self.images_revision,
            self.math_cache.len(),
            self.math_scale_factor.to_bits(),
            crate::design::theme_revision(),
        )
            .hash(&mut hasher);
        hasher.finish()
    }

    /// Ask for the caret to be brought into view. While a request is
    /// unanswered the stronger way of showing it wins, so a jump that centres
    /// isn't downgraded by the cursor move made on the way.
    pub fn request_reveal(&mut self, reveal: crate::editor::renderer::Reveal) {
        let reveal = self
            .reveal_pending
            .map_or(reveal, |(_, pending)| pending.max(reveal));
        self.reveal_request = self.reveal_request.wrapping_add(1);
        self.reveal_pending = Some((self.reveal_request, reveal));
    }

    /// Claim the answer to `request`, if it is the one outstanding.
    pub fn take_reveal(&mut self, request: u64) -> Option<crate::editor::renderer::Reveal> {
        match self.reveal_pending {
            Some((pending, reveal)) if pending == request => {
                self.reveal_pending = None;
                Some(reveal)
            }
            _ => None,
        }
    }

    /// Park `buffer` under `path` so a later visit can resume its undo history.
    ///
    /// Callers must flush unsaved edits before parking; the registry exists to
    /// preserve *history*, not to stand in for saving.
    pub fn retain_buffer(&mut self, path: String, buffer: DocBuffer, scroll_y: f32) {
        self.retained_order.retain(|p| p != &path);
        self.retained_order.push(path.clone());
        self.retained.insert(path, (buffer, scroll_y));

        while self.retained_order.len() > MAX_RETAINED_BUFFERS {
            let evicted = self.retained_order.remove(0);
            self.retained.remove(&evicted);
        }
    }

    /// Reclaim the parked buffer for `path`, but only when it still matches
    /// what is on disk. A file edited outside the app invalidates the parked
    /// history, so in that case the caller falls back to a fresh buffer.
    pub fn take_retained_matching(
        &mut self,
        path: &str,
        disk_text: &str,
    ) -> Option<(DocBuffer, f32)> {
        let matches = self
            .retained
            .get(path)
            .is_some_and(|(buffer, _)| buffer.text() == disk_text);

        if !matches {
            self.retained.remove(path);
            self.retained_order.retain(|p| p != path);
            return None;
        }

        self.retained_order.retain(|p| p != path);
        self.retained.remove(path)
    }

    /// Apply `edit` to the parked buffer for `path`, if there is one.
    pub fn update_retained(&mut self, path: &str, edit: impl FnOnce(&mut DocBuffer)) {
        if let Some((buffer, _)) = self.retained.get_mut(path) {
            edit(buffer);
        }
    }

    /// Drop the parked buffer for `path`, and for anything under it when
    /// `path` is a folder. Used when an entry is deleted or renamed so stale
    /// history cannot be resurrected under a new file.
    pub fn forget_retained(&mut self, path: &str) {
        let child_prefix = format!("{path}/");
        let gone = |p: &String| p == path || p.starts_with(&child_prefix);
        self.retained.retain(|p, _| !gone(p));
        self.retained_order.retain(|p| !gone(p));
    }

    /// Drop every parked buffer. Used when the vault changes: relative paths
    /// from the old vault must not resurrect history in the new one.
    pub fn forget_all_retained(&mut self) {
        self.retained.clear();
        self.retained_order.clear();
    }

    /// Absorb another pane's parked buffers into `self` (preserving recency order).
    /// Existing entries in `self` win if the same path is present in both.
    pub fn absorb_retained(&mut self, other: &mut EditorPane) {
        let order = std::mem::take(&mut other.retained_order);
        for path in order {
            if let Some((buffer, scroll_y)) = other.retained.remove(&path)
                && !self.retained.contains_key(&path)
            {
                self.retain_buffer(path, buffer, scroll_y);
            }
        }
    }

    /// Arm the autosave debounce. Called whenever buffer text changes.
    pub fn mark_dirty_now(&mut self) {
        self.autosave_pending_since = Some(Instant::now());
    }

    /// True when the debounce window has elapsed and a write should happen.
    pub fn autosave_due(&self) -> bool {
        self.autosave_pending_since
            .is_some_and(|since| since.elapsed() >= AUTOSAVE_DEBOUNCE)
    }

    // ── Highlighting ─────────────────────────────────────────────────

    /// Bring highlighting in step with the buffer. Only the lines an edit can
    /// have affected are re-highlighted, and it happens synchronously, so the
    /// lines on screen always match the text. Returns the range of lines whose
    /// resources (images, PDF crops, math) may have changed.
    pub fn refresh_highlighting(&mut self) -> std::ops::Range<usize> {
        let dirty = self.highlight.update_rope(self.buffer.rope());
        let len = self.highlight.lines.len();
        let mut start = dirty.start.min(len);
        let end = dirty.end.min(len);
        // Edits inside a fenced math block update the consolidated equation on
        // the block's opening fence line, which may sit above `dirty.start`.
        if start < len && self.highlight.lines[start].is_math_block {
            let block_id = self.highlight.lines[start].block_id;
            while start > 0 && self.highlight.lines[start - 1].block_id == block_id {
                start -= 1;
            }
        }
        start..end
    }

    /// Handle messages that mutate only this pane's own state: caching a
    /// rendered LaTeX image. Arms that
    /// need vault paths to resolve resources (`HighlightReady`) stay on the
    /// shell.
    pub fn update(&mut self, message: EditorMessage) -> Task<EditorMessage> {
        match message {
            EditorMessage::MathRendered(tex, is_block, scale, ink, res) => {
                // Drop results rasterized for a display scale we've since
                // moved away from (the cache was flushed on rescale; a stale
                // insert would stay blurry until the next flush).
                // Also drop renders in a colour from before a theme switch.
                let key = (tex, is_block);
                if (scale - self.math_scale_factor).abs() < 0.01
                    && ink == crate::design::tokens().doc_math
                {
                    match res {
                        Ok(render) => {
                            std::sync::Arc::make_mut(&mut self.math_cache)
                                .insert(key.clone(), render);
                        }
                        Err(_) => {
                            // Half-typed TeX fails a new way per keystroke;
                            // keep the memory of failures bounded.
                            if self.failed_math.len() > MAX_FAILED_MATH {
                                self.failed_math.clear();
                            }
                            self.failed_math.insert(key.clone());
                        }
                    }
                }
                self.pending_math.remove(&key);
                Task::none()
            }
            _ => Task::none(),
        }
    }

    // ── Resource loading for rendered content ────────────────────────
}

#[cfg(test)]
mod tests;
