# Evolution Plan

Active engineering, usability, and capability plan for MD Editor (as of 2026-11-30).
This plan subsumes the scheduled items formerly tracked in [`docs/open-items.md`](open-items.md);
unscheduled/deferred items, hardware checks, and owner actions remain there. Remove items from
this plan as they land and document finished behaviour in [`wiki/`](../wiki/Home.md).

**North Star:** Compound the application's engineering rigor, daily research usability, and
personal intellectual leverage on plain local files — without sacrificing durability, zero-idle
CPU, or the strict headless `md-editor-core` boundary.

---

## Architectural Constraints & Guardrails

Every phase below respects these codebase-verified constraints:

- **`size_lint` headroom first.** `core/src/pdf/worker.rs`, `native/src/editor/highlight.rs`,
  `native/src/graph_state.rs`, and `native/src/editor_state.rs` sit near the 800-line non-test
  limit in `native/src/size_lint.rs`. Split along natural seams before adding logic.
- **`.ink.svg` dual-mode contract.** External viewers (browsers, GitHub, Inkscape) must still
  render every `.ink.svg` faithfully. Any backdrop placed on an ink page writes a self-contained
  image (`data:image/png;base64,…` or relative image `href`) inside `<g id="ink-backdrops">`
  while keeping lossless source metadata (`pdf://` URI, crop, transform) in
  `<metadata id="md-editor-ink">`.
- **Worker/SQLite separation.** The dedicated PDFium worker (`core/src/pdf/worker.rs`) never
  locks `AppState::db`. Per-page extracted text and character bounds stay in a stamp-invalidated
  in-memory LRU inside the worker; `pdf_text_cache` in SQLite remains the whole-document FTS5
  cache.
- **Wikilink collision safety.** Extensionless `[[Name]]` lookups in `core/src/file_index.rs`
  stay strictly Markdown-only so `[[Attention]]` never hijacks `notes/Attention.md` to
  `papers/Attention.pdf`. Vault-wide non-Markdown links resolve through a separate exact-filename
  index (`[[Attention.pdf]]`, `[[Diagram.ink.svg]]`).
- **Pane-scoped async routing.** `native/src/app/workspace.rs` routes background task
  completions back to the spawning pane (`PaneId`). Refactoring sub-states in W7 must carry
  explicit `PaneId` provenance on pane-owned message families rather than relying on
  `thread_local! CURRENT` across awaits.

---

## Phase 0 — Pre-Flight Splits & Bug Fixes

Immediate reliability fixes and module headroom so later phases never fight `size_lint`.

- **Light-theme inline sketch visibility (`native/src/ink/raster.rs`, `native/src/app/settings_handler.rs`).**
  `ink::raster::render` currently paints raw stroke RGBA (`#e3e6ed` from dark mode) onto a
  transparent pixmap without remapping neutral strokes (`is_neutral_color`), and switching
  Dark ↔ Light themes does not invalidate `.ink.svg` entries in `EditorPane::image_cache`.
  Remap neutral strokes to `design::tokens().doc_text` during rasterization and mark cached
  `.ink.svg` entries stale on theme change.
- **OS-native storage directories (`core/src/state.rs`).**
  `data_dir()`, `log_dir()`, and `cache_dir()` currently check only `XDG_*` and `HOME`, falling
  back to `.` on Windows. Add `#[cfg(windows)]` (`LOCALAPPDATA`) and `#[cfg(target_os = "macos")]`
  (`~/Library/Application Support`, `Logs`, `Caches`) while preserving XDG on Linux and
  `MD_EDITOR_DATA_DIR` everywhere.
- **Pre-flight seam splits.**
  - Split `core/src/pdf/worker.rs` → extract `core/src/pdf/worker/page_cache.rs`.
  - Split `native/src/editor/highlight.rs` → extract `native/src/editor/highlight/tags.rs`.
  - Split `native/src/editor_state.rs` → extract `native/src/editor_state/resources.rs`.
- **CI hygiene (`.github/workflows/windows-build.yml`).**
  Trigger release archive packaging on `tags: ['v*']` and `workflow_dispatch` rather than every
  push to `main` (which `ci.yml` already tests on Linux and Windows).

**Verification:** `cargo test --workspace`, `scripts/clippy-ratchet.sh`, new unit test asserting
dark-drawn neutral `.ink.svg` renders dark pixels in Light Theme, and Windows/macOS path unit
tests in `core/src/state/tests.rs`.

---

## Phase 1 — Core Speed & Two-Pane Research Flow

Remove hot-path keystroke/rendering friction and unlock the highest-impact paper-reading
workflows in two-pane mode.

- **O(delta) keystroke highlighting & resource walk (`EditorPane::refresh_highlighting`, `editor/highlight.rs`).**
  Feed Rope line slices / edit ranges to `Highlighted::update` instead of copying the whole note
  into a `String` on every keystroke, and return the dirty line range so `load_images`,
  `take_wanted_pdf_crops`, and `load_math` scan only changed lines on edits (full scan only on
  open, rescale, or theme switch).
- **Single-style, zero-decode LaTeX rendering (`editor_state.rs::render_latex_task`).**
  Key `math_cache` by `(tex, is_block)` so formulas rasterize once at the style actually used
  (cutting CPU and bitmap RAM ~50%), parse the AST once, and read `(width, height)` in $O(1)$
  from the 24-byte PNG `IHDR` chunk instead of full CPU PNG decoding via `image::load_from_memory`.
  Share the cache across panes via `Arc` (invalidated on DPR or theme change).
- **In-worker PDF `PageText` LRU (`core/src/pdf/worker/page_cache.rs`).**
  Add a bounded, `FileStamp`-invalidated LRU of extracted page text + character bounding boxes
  inside `Worker` so repeat in-PDF `Ctrl+F`, loose-whitespace search, selection hit-testing, and
  cross-reference previews avoid re-running PDFium text extraction.
- **Same-PDF dual-viewport split (`native/src/app/panes.rs`).**
  Keep single-pane ownership for mutable `.md` buffers, but allow opening the same read-only
  `.pdf` in both Pane A and Pane B at independent page/zoom positions (e.g., reading a proof
  beside definitions or figures) with live highlight updates shared between both `PdfPane`s.
- **Direct companion-pane insertion (`native/src/app/pdf_select.rs`, `native/src/pdf_notes.rs`).**
  In `PDF + Note` split view, allow `Alt-drag` figure crops and *"Quote Highlight to Companion
  Note"* to insert directly at the open companion `DocBuffer` caret as a single undoable edit
  (`Ctrl+Z`), persisted through normal autosave.

**Verification:** `s13` 20k-line typing benchmark, math cache unit tests, worker page-cache hit
tests, headless e2e scenarios for same-PDF dual split and companion-pane crop insert + undo.

---

## Phase 2 — Unified Retrieval & Epistemic Graph

Make connecting ideas across notes, PDFs, highlights, and sketches fast and exact without
adding ceremony.

- **Collision-safe vault asset resolution (`core/src/file_index.rs`, `native/src/app/vault_links.rs`).**
  Keep `names` (stem lookup) Markdown-only; add `assets_by_name` keyed by lowercased
  `filename.ext` so bare `[[Paper.pdf]]` and `[[Sketch.ink.svg]]` resolve across subfolders
  (same-folder first, then shortest path) and update automatically on file/folder rename.
- **Unified hierarchical `#tags` (inline + YAML frontmatter).**
  Support nested tags (`#ml/attention`, `#systems/consensus`) in both YAML `tags:` and body text
  with strict lexical rules (whitespace/SOL boundary, outside `code_spans::in_code` and links,
  rejecting `#include`, `#![…]`, pure digits `#123`, and hex color literals `#18181b`). Wire into
  editor pill styling, `#` autocomplete, `Ctrl+Shift+F` search filtering, and graph filtering.
- **Embedded PDF metadata for `@` citations (`core/src/citations.rs`).**
  Read `/Title`, `/Author`, year, and DOI/arXiv identifiers from PDF metadata (cached in
  `pdf_documents`) so `@` completion works on raw downloaded PDFs without manual renaming.
- **Label-aware graph fit & epistemic lenses (`native/src/graph_state/`).**
  Include estimated label pixel widths in `fit_to_bounds` so edge node labels never clip. Add
  toolbar lenses over `queries.rs`'s index-keyed `Vec<bool>` mask:
  - *Ungrounded claims:* notes with `[!claim]` callouts lacking `supports::` / `derives::` edges.
  - *Contradiction clusters:* neighborhoods around `contradicts::` edges.
  - *Unprocessed papers:* PDFs with highlights in `pdf_annotations` and zero links to notes.
- **Recency-weighted Daily Desk & `pdf://` crop drift badges (`core/src/daily.rs`, `native/src/editor/`).**
  Rank Daily Desk `[!question]`/`[!claim]` callouts by recency instead of alphabetical path,
  surface recent unlinked PDF highlights, and append a daily summary of notes edited and PDFs
  read. Show an amber **Drift** badge on `pdf://…&crop=` blocks when the underlying PDF changes,
  with one-click re-crop.

**Verification:** `core/src/massive_tests.rs` + `Attention.md` vs `Attention.pdf` collision tests,
tag lexical edge-case suite (`#include`, `#18181b`, `[[Note#Heading]]`, `pdf://…#page=2`), and
headless e2e graph lens + tag search coverage.

---

## Phase 3 — Visual Thinking & Ink Canvas v2

Turn `native/src/ink/` into a full visual thinking whiteboard integrated cleanly with notes and
PDFs.

- **`.ink.svg` `FORMAT_VERSION = 2` (`native/src/ink/document.rs`, `svg.rs`, `canvas.rs`).**
  Add backwards-compatible `PaperTone` (`Adaptive`, `Dark`, `Light`; v1 loads as `Adaptive`) and
  a paper-tone toggle in the ink toolbar while keeping semantic neutral ink (`ink-neutral`)
  distinct from fixed accent colors.
- **Dual-mode figure & image backdrops (`native/src/ink/backdrop.rs`).**
  Paste or drop vault images and `pdf://` figure crops onto the ink canvas as movable/scalable
  backdrop layers beneath strokes. Export `<g id="ink-backdrops">` with embedded PNG data URIs
  (or relative image links) for external SVG viewers alongside lossless `pdf://` metadata in
  `<metadata id="md-editor-ink">` for jump-to-source inside MD Editor.
- **Window-scoped drops & live inline refresh (`native/src/app/shell.rs`, `native/src/app/ink.rs`).**
  Route `window::Event::FileDropped` by `window_id` so drops on `ink_window` open/embed in the
  ink canvas instead of `main_window`. When `ink_window` saves a `.ink.svg` shown in an open
  Markdown pane, refresh its inline raster immediately (do not suppress cross-window ink updates
  via `SELF_WRITE_GRACE`).
- **Hold-to-snap geometry & lasso tools (`native/src/ink/snap.rs`, `native/src/ink/mod.rs`).**
  Dwell (~280 ms) at stroke end to snap rough strokes into crisp lines, arrows, rectangles, or
  ellipses (single `Ctrl+Z` reverts to the raw stroke). Extend `Tool::Lasso` with resize handles,
  recolor/width adjustment, duplicate (`Ctrl+D`), and copy as SVG/PNG.
- **Wayland pen tuning (`native/src/ink/pen_wayland.rs`, `radial.rs`).**
  Add Soft / Linear / Firm pressure curve presets and a live nib-diameter hover cursor; verify
  pressure and barrel-button ring ergonomics on Wacom Wayland hardware.

**Verification:** Round-trip v1/v2 `.ink.svg` tests, standalone SVG backdrop validity tests,
headless e2e cross-window ink refresh test, and real-hardware Wayland pen pass.

---

## Phase 4 — History, Pane-Safe W7 & Upstream

Long-term note safety, strict message boundaries, remaining Folio polish, and shedding vendored
fork debt.

- **Checkpointed note history & Git scrubber (`core/src/state.rs` `user_version = 6`).**
  Add `note_snapshots` recorded only on semantic checkpoints (open, explicit `Ctrl+S`, tab/pane
  close, or ≥5 min idle delta), deduplicated by `content_hash` and pruned with exponential
  retention (all today, hourly for 7 days, daily for 30 days, capped per note). Merge read-only
  `git log --follow` commits into the same scrubbable history drawer when the vault is a Git repo.
- **Pane-safe Code Health W7 (`native/src/messages.rs`, `native/src/app/`).**
  Have views emit their own family enums and narrow sub-states to consume only their own message
  family, using explicit `PaneMessage(PaneId, …)` envelopes for pane-owned families
  (`EditorMessage`, `PdfMessage`, `TabsMessage`).
- **Folio UI polish leftovers.**
  Floating PDF text-selection popover (Highlight / Quick Note / Quote to Companion Note / Copy),
  italic source reveal styling, checkerboard behind transparent images, and loading shimmer for
  slow PDF pages and crops.
- **Upstream maintenance.**
  Submit `vendor/winit/md-editor-patches/0001-wayland-tablet-input.patch` to `rust-windowing/winit`
  and report the two `iced_test` 0.14 headless screenshot bugs to `iced-rs/iced`.

**Verification:** `RENDER_PROPERTY_CASES=3000 cargo test -p md-editor-native properties`,
full e2e suite (`S1–S17`), `scripts/clippy-ratchet.sh`, `size_lint`, and `scripts/readme-media.sh`.
