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

All scheduled phases (Phases 0–4) of the 2026-11-30 Evolution Plan have landed. Remaining
unscheduled items, hardware checks, and upstream owner actions are tracked in
[`docs/open-items.md`](open-items.md).
