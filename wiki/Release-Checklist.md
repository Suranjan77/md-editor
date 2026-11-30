# Release Checklist

Everything to verify before packaging an MD Editor build.

---

## 1. Build & Test

```bash
cargo fmt --check               # must be clean
cargo check --workspace
cargo test --workspace          # expect every test to pass (a few renderer harnesses are #[ignore]d by design)
RENDER_PROPERTY_CASES=3000 cargo test -p md-editor-native properties
cargo test -p md-editor-native s13 -- --ignored   # e2e at scale: 20k-line note, 2,000-note vault
scripts/clippy-ratchet.sh       # must match clippy-baseline.txt
cargo build --release
```

Expected artifacts:

- Windows — `target\release\md-editor.exe`
- Linux / macOS — `target/release/md-editor`
- the PDFium shared library, copied next to the executable by the build script

The PDFium download is pinned and checksum-verified by default (`DEFAULT_PDFIUM_RELEASE` and
`pinned_sha256` in `core/build_pdfium.rs`). Check the build log says
`PDFium archive checksum verified` (or `already cached`).

---

## 2. Durability Checks — Run These First

Pass/fail, not judgement calls. **If any one fails, the build does not ship**, regardless of
what else works. See [Data Flows & Durability Invariants](Data-Flows-and-Durability-Invariants.md)
for what each is protecting.

- [ ] **Kill it mid-edit.** Type into a note, then `kill -9` the process without saving.
      Reopen the vault: no characters lost, no truncated or empty file, no stray `.tmp` files
      in the folder.
- [ ] **Switch with unsaved edits.** Edit a note, click straight to another file, then come
      back. The edits are on disk and `Ctrl+Z` still walks back through the history from
      before the switch.
- [ ] **Undo is word-sized.** Type a sentence, press `Ctrl+Z` once. A run of typing
      disappears, not a single character.
- [ ] **Leave a note by every route.** With unsaved edits, in turn: click another note, click
      an image, and close the window. In each case the edits reach disk, and the undo history
      survives wherever the note is reopened.
- [ ] **Session restored.** Quit and relaunch: same window size, same file, same scroll offset
      and cursor position.
- [ ] **Zero idle CPU.** Leave the settled window alone and check `top` or `htop`: 0.0%.

---

## 3. Motion & Palette Checks

- [ ] Toggle the sidebar, table of contents, and backlinks. Each **slides** rather than
      snapping, and the window goes idle once the transition finishes.
- [ ] Trigger a toast by saving a file. It fades in and out rather than blinking.
- [ ] Press `Ctrl+P` and type immediately without clicking — the query field already has focus.
- [ ] Type a few letters of a note's name; the note appears among the results. Move the
      highlight with `↑`/`↓` and open it with `Enter`.
- [ ] Type a command's initials (for example `sv`) and confirm it ranks first. Press `Escape`
      and confirm the palette closes.
- [ ] Type near the bottom of a long note. The page glides just far enough to keep the caret
      clear of the edge — it never re-centres on every key.
- [ ] Jump to a search match or a table-of-contents heading. It glides to the middle of the
      view; turning the wheel mid-glide stops it.
- [ ] Move the caret with the arrows. It glides between nearby places and cuts across long
      jumps; at rest it fades in and out, and after about 20 seconds it stays lit and the
      window goes idle.
- [ ] Click past the end of a wrapped row. The caret stays at the end of that row.
- [ ] Drag a selection across several paragraphs. It is one shape, with no gaps between
      lines and rounded corners only where it sticks out.
- [ ] Type `👩‍💻`, then press `Backspace` once. The whole emoji goes.

---

## 4. Smoke Test

Use a **fresh temporary vault**:

### Vault and markdown
- [ ] Open a vault; the sidebar indexes folders, markdown files, PDFs, and images.
- [ ] Create, edit, save, reopen, and delete a markdown file.
- [ ] Confirm `.git` and `node_modules` are not listed.
- [ ] Edit a file outside the app and confirm the watcher picks the change up.

### Search
- [ ] `Ctrl+F` in markdown: highlighted matches plus next/previous navigation.
- [ ] Toggle regex and match case; run a replace-all and confirm `Ctrl+Z` undoes it.
- [ ] Global search from the toolbar: both markdown and PDF results appear.

### PDF
- [ ] Open a PDF: continuous rendering, fit-to-width, zoom, TOC, internal links, scrolling.
- [ ] Open a PDF **without** embedded bookmarks and confirm a recovered outline appears,
      marked as synthetic — or is correctly empty for a scanned document.
- [ ] Right-click a numbered cross-reference (an equation, figure, or table) and confirm the
      preview shows the target.
- [ ] Select PDF text, copy it, paste it elsewhere.
- [ ] Search inside the PDF: matches highlight and next/previous scrolls the active match into
      view. Toggle **Loose WS** and confirm a phrase that wraps across a line break matches.
- [ ] Create several highlights on different pages and confirm the colour cycles.
- [ ] Add a quick note to a highlight.
- [ ] Run the orphan report and confirm it states how many annotations were checkable.

### Linked notes and split view
- [ ] Link one highlight to a **new** markdown note through the picker.
- [ ] Link another highlight to the **same** note; a new section is appended, not overwritten.
- [ ] Re-link the first highlight and confirm nothing is duplicated.
- [ ] `Ctrl` + click the generated `pdf://` link and confirm the PDF opens at the target page
      with the highlight focused.
- [ ] Confirm opening a linked note in split view does **not** reset the PDF to page 1.
- [ ] In split view, scroll or click the PDF pane and press `Ctrl+F` — PDF search opens. Then
      interact with the markdown pane and press `Ctrl+F` — markdown search opens.
- [ ] Check the Backlinks panel of the linked note lists the highlight.

### Other
- [ ] Open image files and confirm the preview renders.
- [ ] Open the study tracker, start and stop a session, edit the configuration, restart the
      app, and confirm the state persisted.
- [ ] Open a `.md` file from the file manager and confirm it opens in MD Editor.

---

## 5. Packaging (Arch Linux)

- [ ] Bump `version` in `Cargo.toml` and `pkgver` in `packaging/arch/md-editor/PKGBUILD`,
      tag `v<version>`, then run `updpkgsums` and `makepkg --printsrcinfo > .SRCINFO` in
      `packaging/arch/md-editor/`.
- [ ] If the PDFium pin moved, `_pdfium` and its checksum match `core/build_pdfium.rs` in
      both PKGBUILDs.
- [ ] `scripts/build-arch-package.sh` succeeds (it runs `check()`), and `namcap` is clean on
      the PKGBUILDs and the built package.

### Install check

- [ ] `pacman -U` the package on a machine (or user) with no data yet: MD Editor appears
      in the app launcher with its icon, and first launch creates
      `~/.local/share/md-editor/md_editor_settings.sqlite` and
      `~/.local/state/md-editor/md-editor.log` — nothing beside `/usr/bin/md-editor`.
- [ ] PDFs open (PDFium found in `/usr/lib/md-editor/`; the log says `PDFium bound`).
- [ ] Upgrade over an existing install: settings, highlights and study history remain.
- [ ] With a database from an old portable build beside the executable and none in
      `~/.local/share/md-editor/`, first launch copies it (log: `Migrated settings
      database`).
- [ ] `pacman -R`: the binary, desktop entry and icons are gone; the data folders remain.

---

## 6. Known Constraints

State these in release notes; they are design decisions, not defects.

- **PDF annotations are sidecar records.** The original PDF files are never modified —
  annotations live in SQLite and `<vault>/.md-editor/` so they sync with the vault, though
  they are not embedded inside the `.pdf` for third-party viewers.
- **PDF text selection, search, and reference recognition require an embedded text layer.**
  Scanned or image-only PDFs need OCR outside the app.
- **PDFium operations run on one worker thread.** Navigation prioritizes the newest target
  page, but an operation already in flight cannot be interrupted.
- **Window position is not restored**, only window size.
