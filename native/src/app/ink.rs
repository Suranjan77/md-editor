//! Handwritten notes: the ink window, pen and pointer input, tools and saving pages.

use super::*;
use crate::messages::InkMessage;

impl MdEditor {
    /// Handle a message routed here by [`MdEditor::update_inner`].
    pub(super) fn update_ink(&mut self, message: InkMessage) -> Task<Message> {
        match message {
            // ── Ink (handwritten notes) ──────────────────────────
            InkMessage::PenHookReady(raw_window_id) => {
                match crate::ink::pen::install(raw_window_id) {
                    Ok(()) => log::info!("Pen input ready (pressure, eraser, barrel button)"),
                    // Not fatal: the surface still works with a mouse.
                    Err(e) => log::warn!("Pen input unavailable: {e}"),
                }
                Task::none()
            }
            InkMessage::Toggle => match self.ink_window {
                // Already open: closing the window tears down the surface via
                // the close event, so there is one path for both routes out.
                Some(id) => iced::window::close(id),
                None => self.open_ink_window(),
            },
            InkMessage::PenSamples(samples) => {
                // The ink window's own factor: the two windows can sit on
                // monitors with different scaling.
                self.ink.apply_samples(&samples, crate::ink::scale_factor());
                Task::none()
            }
            InkMessage::PointerDown(x, y) => {
                // Mouse fallback: no pressure, so use a fixed mid-weight.
                self.ink.begin(
                    crate::ink::stroke::Vec2::new(x, y),
                    crate::ink::canvas::MOUSE_PRESSURE,
                    false,
                );
                Task::none()
            }
            InkMessage::PointerMove(x, y) => {
                self.ink.extend(
                    crate::ink::stroke::Vec2::new(x, y),
                    crate::ink::canvas::MOUSE_PRESSURE,
                );
                Task::none()
            }
            InkMessage::PointerUp => {
                self.ink.finish();
                Task::none()
            }
            InkMessage::HoverMoved(x, y) => {
                self.ink.set_hover(crate::ink::stroke::Vec2::new(x, y));
                Task::none()
            }
            InkMessage::ToolSelected(tool) => {
                if self.ink.tool != tool {
                    // Leaving the lasso behind should not leave a selection
                    // highlighted with no way to act on it.
                    if tool != crate::ink::Tool::Lasso {
                        self.ink.clear_selection();
                    }
                    self.ink.tool = tool;
                }
                Task::none()
            }
            InkMessage::EraserModeSelected(mode) => {
                self.ink.eraser_mode = mode;
                Task::none()
            }
            InkMessage::PaperSelected(paper) => {
                self.ink.set_paper(paper);
                Task::none()
            }
            InkMessage::PaperToneSelected(tone) => {
                self.ink.set_paper_tone(tone);
                Task::none()
            }
            InkMessage::PressureCurveSelected(curve) => {
                self.ink.pressure_curve = curve;
                Task::none()
            }
            m @ (InkMessage::DuplicateSelection
            | InkMessage::ScaleSelection(_)
            | InkMessage::CopySelectionSvg
            | InkMessage::CopySelectionPng
            | InkMessage::ColorSelected(_)
            | InkMessage::SizeSelected(_)) => self.update_ink_selection_and_style(m),
            InkMessage::Pan { dx, dy } => {
                self.ink.pan_by(crate::ink::stroke::Vec2::new(dx, dy));
                Task::none()
            }
            InkMessage::Zoom { x, y, notches } => {
                self.ink
                    .zoom_by_wheel(crate::ink::stroke::Vec2::new(x, y), notches);
                Task::none()
            }
            InkMessage::ZoomStep(notches) => {
                self.ink.zoom_step(notches);
                Task::none()
            }
            InkMessage::ResetView => {
                self.ink.reset_view();
                Task::none()
            }
            InkMessage::DeleteSelection => {
                if self.ink.is_visible() {
                    self.ink.delete_selection();
                }
                Task::none()
            }
            // Guarded so the shared Ctrl+Z / Ctrl+Y bindings only reach the ink
            // surface while it is the one on screen.
            InkMessage::Undo => {
                if self.ink.is_visible() {
                    self.ink.undo();
                }
                Task::none()
            }
            InkMessage::Redo => {
                if self.ink.is_visible() {
                    self.ink.redo();
                }
                Task::none()
            }
            InkMessage::Clear => {
                self.ink.clear();
                Task::none()
            }
            InkMessage::Save => self.save_ink_page(false),
            InkMessage::AutosaveElapsed => {
                // Never mid-stroke: the live stroke is not in the document yet,
                // and a write is a stall the pen would feel.
                if self.ink.is_drawing() {
                    Task::none()
                } else {
                    self.flush_ink_page()
                }
            }
            // `dirty` is settled when the write happens, not here: strokes
            // drawn before this message arrives must stay unsaved.
            InkMessage::Saved(result) => {
                self.ui.toast = Some(match result {
                    Ok(path) => format!("Saved {path}"),
                    Err(e) => e,
                });
                Task::none()
            }
        }
    }

    /// Open the detached handwriting window.
    pub(super) fn open_ink_window(&mut self) -> Task<Message> {
        if let Some(id) = self.ink_window {
            // Already open — surface it instead of opening a second one.
            return iced::window::gain_focus(id);
        }

        let (id, open) = iced::window::open(crate::ink_window_settings());
        self.ink_window = Some(id);
        self.ink.set_visible(true);
        self.active_panel = ActivePanel::Ink;
        open.discard()
    }

    /// Tear down the handwriting surface after its window goes away, saving
    /// the page first.
    pub(super) fn ink_window_closed(&mut self) -> Task<Message> {
        let saved = self.flush_ink_page();
        self.ink_window = None;
        // Stops pen capture and drops any half-drawn stroke.
        self.ink.set_visible(false);
        self.active_panel = ActivePanel::Markdown;
        saved
    }

    /// Load a handwritten page from the vault and show it in its own window.
    pub(super) fn open_ink_page(&mut self, path: &str) -> Task<Message> {
        let Some(root) = self.vault.root.clone() else {
            return Task::none();
        };

        if self.ink.path.as_deref() == Some(path) {
            // Already on the canvas, possibly with unsaved strokes: reloading
            // would throw them away.
            return self.open_ink_window();
        }
        // The canvas holds one page; write the current one before replacing it.
        let saved = self.flush_ink_page();
        if self.ink.dirty {
            self.ui.toast = Some(format!(
                "Not opening {path}: the current handwritten page could not be saved"
            ));
            return saved;
        }

        match crate::ink::load_from_vault(&root, path) {
            Ok(document) => {
                self.ink.load(document, Some(path.to_string()));
                self.open_ink_window()
            }
            Err(e) => {
                self.ui.toast = Some(e);
                Task::none()
            }
        }
    }

    /// Start a sketch for the open note: an empty page beside it
    /// (`<note>-sketch.ink`, numbered if taken), its image inserted at the
    /// caret, and the page open in the ink window. The note's picture follows
    /// the drawing as the page autosaves.
    pub(super) fn insert_sketch(&mut self) -> Task<Message> {
        let (Some(root), Some(note)) = (self.vault.root.clone(), self.active_path.clone()) else {
            self.ui.toast = Some("Open a note to sketch in".to_string());
            return Task::none();
        };
        let saved = self.flush_ink_page();
        if self.ink.dirty {
            self.ui.toast = Some(
                "Not starting a sketch: the current handwritten page could not be saved".into(),
            );
            return saved;
        }
        let derived = format!(
            "{}-sketch.{}",
            strip_extension(&note),
            crate::ink::INK_EXTENSION
        );
        let path = unique_ink_path(&derived, |candidate| {
            crate::ink::page_exists(&root, candidate)
        });
        let document = crate::ink::document::InkDocument::new();
        if let Err(e) = crate::ink::save_to_vault(&root, &path, &document) {
            self.ui.toast = Some(format!("Could not create {path}: {e}"));
            return saved;
        }
        self.vault.entries = md_editor_core::vault::list_vault(&self.state).unwrap_or_default();
        self.ink.load(document, Some(path.clone()));
        let line = md_editor_core::attachments::image_markdown(Some(&note), &path)
            .replacen("![", "![sketch", 1);
        let insert = self.run_editor_command(EditorCommand::InsertBlock(line));
        Task::batch(vec![saved, insert, self.open_ink_window()])
    }

    /// Save the page if it has unsaved strokes and there is a vault to save
    /// it in. Used by autosave and before the page is closed or replaced.
    pub(super) fn flush_ink_page(&mut self) -> Task<Message> {
        if self.ink.dirty && self.vault.root.is_some() {
            self.save_ink_page(true)
        } else {
            Task::none()
        }
    }

    /// Write the handwriting surface to the vault, choosing a path on first
    /// save from the note being annotated, or the date when none is open.
    ///
    /// `quiet` (autosave) skips the success toast and reports a failure only
    /// when it differs from the last one.
    pub(super) fn save_ink_page(&mut self, quiet: bool) -> Task<Message> {
        let Some(root) = self.vault.root.clone() else {
            if quiet {
                return Task::none();
            }
            return Task::done(Message::Ink(InkMessage::Saved(Err(
                "Open a vault before saving handwritten notes".to_string(),
            ))));
        };

        let path = match self.ink.path.clone() {
            Some(path) => path,
            None => {
                let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
                let derived = derive_ink_path(self.active_path.as_deref(), &stamp);
                // A note can have several pages; never overwrite one that
                // already exists.
                let path = unique_ink_path(&derived, |candidate| {
                    crate::ink::page_exists(&root, candidate)
                });
                self.ink.path = Some(path.clone());
                path
            }
        };

        let created = !crate::ink::page_exists(&root, &path);
        match crate::ink::save_to_vault(&root, &path, &self.ink.document) {
            Ok(()) => {
                self.ink.dirty = false;
                self.ink.last_save_error = None;
                if created {
                    // List the new page now rather than when the watcher's
                    // debounce gets round to it.
                    self.vault.entries =
                        md_editor_core::vault::list_vault(&self.state).unwrap_or_default();
                }
                // Every open note pane showing this page follows it immediately,
                // never suppressed by `SELF_WRITE_GRACE` or the watcher debounce.
                let path_for_refresh = path.clone();
                let refresh = self.for_each_pane(|app| {
                    app.refresh_note_images(std::slice::from_ref(&path_for_refresh))
                });
                if quiet {
                    refresh
                } else {
                    Task::batch(vec![
                        refresh,
                        Task::done(Message::Ink(InkMessage::Saved(Ok(path)))),
                    ])
                }
            }
            Err(e) => {
                log::warn!("Saving handwritten page {path} failed: {e}");
                let repeat = self.ink.last_save_error.as_deref() == Some(e.as_str());
                self.ink.last_save_error = Some(e.clone());
                if quiet && repeat {
                    Task::none()
                } else {
                    Task::done(Message::Ink(InkMessage::Saved(Err(e))))
                }
            }
        }
    }
    fn update_ink_selection_and_style(&mut self, message: InkMessage) -> Task<Message> {
        match message {
            InkMessage::DuplicateSelection => {
                self.ink.duplicate_selection();
                Task::none()
            }
            InkMessage::ScaleSelection(factor) => {
                self.ink.scale_selection(factor);
                Task::none()
            }
            InkMessage::CopySelectionSvg => {
                if let Some(svg) = self.ink.selection_as_svg() {
                    self.ui.toast = Some("Copied selection as SVG".to_string());
                    return iced::clipboard::write(svg);
                }
                Task::none()
            }
            InkMessage::CopySelectionPng => {
                if let Some(decoded) = self.ink.selection_as_rgba() {
                    let copied = arboard::Clipboard::new().and_then(|mut cb| {
                        cb.set_image(arboard::ImageData {
                            width: decoded.pixel_width as usize,
                            height: decoded.pixel_height as usize,
                            bytes: std::borrow::Cow::Owned(decoded.rgba),
                        })
                    });
                    self.ui.toast = Some(match copied {
                        Ok(()) => "Copied selection as PNG".to_string(),
                        Err(e) => format!("Could not copy image to clipboard: {e}"),
                    });
                }
                Task::none()
            }
            InkMessage::ColorSelected(color) => {
                if self.ink.tool == crate::ink::Tool::Lasso && self.ink.has_selection() {
                    self.ink.recolor_selection(color);
                } else if self.ink.tool == crate::ink::Tool::Highlighter {
                    self.ink.highlighter_color = color;
                } else {
                    self.ink.color = color;
                }
                Task::none()
            }
            InkMessage::SizeSelected(size) => {
                if self.ink.tool == crate::ink::Tool::Lasso && self.ink.has_selection() {
                    self.ink.resize_selection_width(size);
                } else if self.ink.tool == crate::ink::Tool::Highlighter {
                    self.ink.highlighter_size = size;
                } else {
                    self.ink.options.size = size;
                }
                Task::none()
            }
            _ => Task::none(),
        }
    }

    /// Handle a file dropped directly onto the ink window: `.ink` / `.ink.svg`
    /// opens that sketch page; images are embedded as movable/scalable backdrops.
    pub(super) fn on_ink_file_dropped(&mut self, path: std::path::PathBuf) -> Task<Message> {
        let path_str = path.to_string_lossy().to_string();
        if crate::ink::is_sketch_path(&path_str) {
            if let Some(ref root) = self.vault.root
                && let Ok(rel) = path.strip_prefix(root)
            {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                return self.open_ink_page(&rel_str);
            }
            self.ui.toast = Some("Drop a sketch from inside the open vault to open it".to_string());
            return Task::none();
        }
        match crate::raster::decode(&path) {
            Ok(decoded) => {
                match crate::ink::backdrop::rgba_to_png_bytes(
                    &decoded.rgba,
                    decoded.pixel_width,
                    decoded.pixel_height,
                ) {
                    Ok(png) => {
                        let origin = self
                            .ink
                            .camera
                            .to_page(crate::ink::stroke::Vec2::new(40.0, 40.0));
                        let max_dim = 480.0f32;
                        let scale = (max_dim / decoded.width.max(decoded.height).max(1.0)).min(1.0);
                        let bd = crate::ink::backdrop::InkBackdrop::from_png_bytes(
                            &png,
                            origin,
                            decoded.width * scale,
                            decoded.height * scale,
                            None,
                        );
                        self.ink.add_backdrop(bd);
                        self.ui.toast = Some("Added image backdrop to sketch".to_string());
                    }
                    Err(e) => {
                        self.ui.toast = Some(format!("Could not embed backdrop: {e}"));
                    }
                }
            }
            Err(_) => {
                self.ui.toast = Some("Drop an image or .ink.svg onto the ink canvas".to_string());
            }
        }
        Task::none()
    }
}
///
/// Only a dot in the final component counts: a directory like `course-v1.2/`
/// must not be truncated.
pub(super) fn strip_extension(path: &str) -> &str {
    let file_start = path.rfind('/').map_or(0, |slash| slash + 1);
    let file = &path[file_start..];
    if file.len() > 8 && file.as_bytes()[file.len() - 8..].eq_ignore_ascii_case(b".ink.svg") {
        return &path[..path.len() - 8];
    }
    match path.rfind('.').filter(|dot| !path[*dot..].contains('/')) {
        Some(dot) => &path[..dot],
        None => path,
    }
}

/// `derived`, or the first of `stem-2.ink`, `stem-3.ink`, … not yet `taken`.
pub(super) fn unique_ink_path(derived: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(derived) {
        return derived.to_string();
    }
    let stem = strip_extension(derived);
    let extension = crate::ink::INK_EXTENSION;
    (2..10_000)
        .map(|n| format!("{stem}-{n}.{extension}"))
        .find(|candidate| !taken(candidate))
        .unwrap_or_else(|| format!("{stem}-{}.{extension}", uuid::Uuid::new_v4()))
}

/// Vault-relative path for a handwritten page: beside the note it belongs to
/// when one is open, otherwise a timestamped page at the vault root.
pub(super) fn derive_ink_path(active_path: Option<&str>, timestamp: &str) -> String {
    let extension = crate::ink::INK_EXTENSION;
    match active_path {
        Some(path) => format!("{}.{extension}", strip_extension(path)),
        None => format!("handwritten-{timestamp}.{extension}"),
    }
}
