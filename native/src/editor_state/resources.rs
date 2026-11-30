//! Async image, PDF crop, and LaTeX math resource loading and cache invalidation for [`EditorPane`].

use iced::Task;
use iced::widget::image::Handle;

use super::EditorPane;
use crate::messages::{EditorMessage, Message};

/// Most failed TeX strings remembered before the record is reset.
pub(super) const MAX_FAILED_MATH: usize = 1000;

impl EditorPane {
    /// Decode, off the UI thread, every image the highlighted lines in `range`
    /// show that is neither cached, nor being decoded, nor known to fail. Paths
    /// resolve relative to the active document.
    pub fn load_images_in_range(
        &mut self,
        vault_root: &str,
        active_path: &str,
        range: std::ops::Range<usize>,
    ) -> Task<Message> {
        let Some(base_path) = image_base(vault_root, active_path) else {
            return Task::none();
        };
        let len = self.highlight.lines.len();
        let slice = &self.highlight.lines[range.start.min(len)..range.end.min(len)];
        let mut tasks = Vec::new();
        for line in slice {
            for span in &line.spans {
                let Some(key) = span.image_path.as_ref().filter(|_| span.is_image) else {
                    continue;
                };
                let fresh = self.image_cache.contains_key(key) && !self.stale_images.contains(key);
                if fresh || is_pdf_crop(key) {
                    continue;
                }
                let abs = base_path.join(image_link_path(key));
                if self.failed_images.contains(&abs) || !self.pending_images.insert(abs.clone()) {
                    continue;
                }
                let key = key.clone();
                tasks.push(Task::perform(
                    crate::app::blocking({
                        let abs = abs.clone();
                        move || crate::raster::decode(&abs).map(crate::raster::Decoded::handle)
                    }),
                    move |result| {
                        Message::Editor(EditorMessage::ImageLoaded(
                            key.clone(),
                            abs.clone(),
                            result,
                        ))
                    },
                ));
            }
        }
        Task::batch(tasks)
    }

    /// A decode finished. It is kept only if `key` still resolves to `abs`
    /// from the document open now.
    pub fn image_loaded(
        &mut self,
        key: String,
        abs: std::path::PathBuf,
        result: Result<(Handle, f32, f32), String>,
        vault_root: Option<&str>,
        active_path: Option<&str>,
    ) {
        if !self.pending_images.remove(&abs) {
            return; // forgotten (document switched, file changed) meanwhile
        }
        let current = vault_root
            .zip(active_path)
            .and_then(|(root, active)| image_base(root, active))
            .map(|base| base.join(image_link_path(&key)));
        match result {
            Ok(image) if current.as_ref() == Some(&abs) => {
                self.stale_images.remove(&key);
                self.image_cache.insert(key, image);
                self.images_revision = self.images_revision.wrapping_add(1);
            }
            Ok(_) => {}
            Err(_) => {
                // Gone or unreadable now: stop showing the old picture.
                if self.stale_images.remove(&key) && self.image_cache.remove(&key).is_some() {
                    self.images_revision = self.images_revision.wrapping_add(1);
                }
                self.failed_images.insert(abs);
            }
        }
    }

    /// `pdf://…&crop=` images the lines show that are neither rendered, nor
    /// rendering, nor known to fail. They are marked as rendering: the caller
    /// starts each one and reports back with [`Self::pdf_crop_loaded`].
    #[cfg(test)]
    pub fn take_wanted_pdf_crops(&mut self) -> Vec<String> {
        self.take_wanted_pdf_crops_in_range(0..self.highlight.lines.len())
    }

    /// Like [`Self::take_wanted_pdf_crops`], scanning only `range` of highlighted lines.
    pub fn take_wanted_pdf_crops_in_range(&mut self, range: std::ops::Range<usize>) -> Vec<String> {
        let len = self.highlight.lines.len();
        let slice = &self.highlight.lines[range.start.min(len)..range.end.min(len)];
        let mut wanted = Vec::new();
        for line in slice {
            for span in line.spans.iter().filter(|s| s.is_image) {
                let Some(key) = span.image_path.as_ref().filter(|k| is_pdf_crop(k)) else {
                    continue;
                };
                let fresh = self.image_cache.contains_key(key) && !self.stale_images.contains(key);
                if fresh || self.failed_crops.contains(key) {
                    continue;
                }
                if self.pending_crops.insert(key.clone()) {
                    wanted.push(key.clone());
                }
            }
        }
        wanted
    }

    /// A crop finished rendering. Dropped if the images were forgotten since.
    pub fn pdf_crop_loaded(&mut self, key: String, result: Result<(Handle, f32, f32), String>) {
        if !self.pending_crops.remove(&key) {
            return;
        }
        match result {
            Ok(image) => {
                self.stale_images.remove(&key);
                self.image_cache.insert(key, image);
                self.images_revision = self.images_revision.wrapping_add(1);
            }
            Err(e) => {
                log::warn!("Could not show {key}: {e}");
                if self.stale_images.remove(&key) && self.image_cache.remove(&key).is_some() {
                    self.images_revision = self.images_revision.wrapping_add(1);
                }
                self.failed_crops.insert(key);
            }
        }
    }

    /// Files changed on disk (absolute paths): mark the images the note shows
    /// from them for decoding again, keeping the old pictures up meanwhile.
    /// Any changed PDF re-renders every crop. Returns whether anything shown
    /// is affected (the caller then loads resources).
    pub fn refresh_changed_files(
        &mut self,
        vault_root: &str,
        active_path: &str,
        changed: &[std::path::PathBuf],
        pdf_changed: bool,
    ) -> bool {
        let Some(base) = image_base(vault_root, active_path) else {
            return false;
        };
        let changed: Vec<std::path::PathBuf> = changed.iter().map(|p| lexical(p)).collect();
        let mut affected = false;
        let keys: Vec<String> = self
            .highlight
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .filter(|span| span.is_image)
            .filter_map(|span| span.image_path.clone())
            .collect();
        for key in keys {
            if is_pdf_crop(&key) {
                if pdf_changed {
                    self.failed_crops.remove(&key);
                    self.pending_crops.remove(&key);
                    if self.image_cache.contains_key(&key) {
                        self.stale_images.insert(key.clone());
                    }
                    self.drifted_crops.insert(key);
                    affected = true;
                }
                continue;
            }
            let abs = base.join(image_link_path(&key));
            if !changed.contains(&lexical(&abs)) {
                continue;
            }
            self.failed_images.remove(&abs);
            // A decode in flight may have read the old file: let a new one start.
            self.pending_images.remove(&abs);
            if self.image_cache.contains_key(&key) {
                self.stale_images.insert(key);
            }
            affected = true;
        }
        affected
    }

    /// Mark cached `.ink` / `.ink.svg` images stale so they re-rasterize with
    /// the active theme's neutral ink colour (keeping the previous bitmap on
    /// screen until the new one finishes decoding).
    pub fn invalidate_ink_images(&mut self) {
        for key in self.image_cache.keys() {
            if crate::ink::is_sketch_path(image_link_path(key).as_str()) {
                self.stale_images.insert(key.clone());
            }
        }
        self.pending_images
            .retain(|p| !crate::ink::is_sketch_path(&p.to_string_lossy()));
    }

    /// Drop every decoded image and what is known about missing ones: on a
    /// document switch (links are relative to the note) or when image files
    /// change on disk.
    pub fn forget_images(&mut self) {
        self.image_cache.clear();
        self.pending_images.clear();
        self.failed_images.clear();
        self.pending_crops.clear();
        self.failed_crops.clear();
        self.stale_images.clear();
        self.drifted_crops.clear();
        self.images_revision = self.images_revision.wrapping_add(1);
    }

    /// Drop rendered math (a new display scale or ink colour) and the record
    /// of renders in flight or failed.
    pub fn forget_math(&mut self) {
        self.math_cache = std::sync::Arc::new(std::collections::HashMap::new());
        self.pending_math.clear();
        self.failed_math.clear();
    }

    /// Spawn render tasks for any not-yet-cached math spans. `scale_factor` is
    /// the window's device-pixel ratio; the cache must be flushed when it
    /// changes (see the WindowRescaled handler) since it is not part of the
    /// key. Results carry the scale they were rendered for, so renders still
    /// in flight across a rescale are dropped instead of re-populating the
    /// cache with stale-density bitmaps.
    pub fn load_math(&mut self, scale_factor: f32) -> Task<Message> {
        self.load_math_in_range(scale_factor, 0..self.highlight.lines.len())
    }

    /// Like [`Self::load_math`], scanning only `range` of highlighted lines.
    pub fn load_math_in_range(
        &mut self,
        scale_factor: f32,
        range: std::ops::Range<usize>,
    ) -> Task<Message> {
        self.math_scale_factor = scale_factor;
        let len = self.highlight.lines.len();
        let slice = &self.highlight.lines[range.start.min(len)..range.end.min(len)];
        let mut tasks = Vec::new();
        for line in slice {
            let is_block = line.is_math_block;
            for span in &line.spans {
                if span.is_math {
                    let tex = span
                        .visible_text(false)
                        .trim_matches('$')
                        .trim()
                        .to_string();
                    let key = (tex.clone(), is_block);
                    if !tex.is_empty()
                        && !self.math_cache.contains_key(&key)
                        && !self.failed_math.contains(&key)
                        && self.pending_math.insert(key)
                    {
                        let tex_clone = tex;
                        // Chosen here, on the UI thread, not when the task runs.
                        let ink = crate::design::tokens().doc_math;
                        tasks.push(Task::perform(
                            crate::app::blocking(move || {
                                let render =
                                    render_latex_task(&tex_clone, is_block, scale_factor, ink);
                                (tex_clone, render)
                            }),
                            move |(t, r)| {
                                Message::Editor(EditorMessage::MathRendered(
                                    t,
                                    is_block,
                                    scale_factor,
                                    ink,
                                    r,
                                ))
                            },
                        ));
                    }
                }
            }
        }
        Task::batch(tasks)
    }
}

/// Read `(width, height)` in $O(1)$ from the 24-byte PNG `IHDR` header without
/// decoding the compressed image payload.
pub(crate) fn png_dimensions(bytes: &[u8]) -> Result<(u32, u32), String> {
    if bytes.len() < 24 || &bytes[0..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return Err("Invalid PNG header".to_string());
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Ok((width, height))
}

pub(crate) fn render_latex_task(
    tex: &str,
    is_block: bool,
    scale_factor: f32,
    ink: iced::Color,
) -> Result<crate::editor::renderer::MathRender, String> {
    use ratex_layout::{LayoutOptions, layout, to_display_list};
    use ratex_parser::parser::parse;
    use ratex_render::{RenderOptions, render_to_png};
    use ratex_types::color::Color as RatexColor;
    use ratex_types::math_style::MathStyle;

    // Rasterize once at the exact style and device-pixel density used on screen:
    // `$…$` inline math takes text style at 1.0× logical size; `$$…$$` block math
    // takes display style at `MATH_BLOCK_SCALE`× logical size.
    let scale = scale_factor.clamp(1.0, 6.0);
    let block_scale = crate::editor::renderer::MATH_BLOCK_SCALE;
    let (device_pixel_ratio, style, display_scale) = if is_block {
        (
            (block_scale * scale).min(6.0),
            MathStyle::Display,
            block_scale,
        )
    } else {
        (scale, MathStyle::Text, 1.0)
    };

    let options = RenderOptions {
        font_size: 24.0,
        padding: 4.0,
        background_color: RatexColor {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.0,
        },
        font_dir: String::new(),
        device_pixel_ratio,
    };

    let layout_opts = LayoutOptions::default()
        .with_style(style)
        .with_color(RatexColor {
            r: ink.r,
            g: ink.g,
            b: ink.b,
            a: 1.0,
        });

    let ast = parse(tex).map_err(|e| format!("Parse error: {}", e))?;
    let lbox = layout(&ast, &layout_opts);
    let display_list = to_display_list(&lbox);
    let bytes =
        render_to_png(&display_list, &options).map_err(|e| format!("Render error: {:?}", e))?;

    let (w, h) = png_dimensions(&bytes)?;
    // Logical size = (bitmap pixels / raster DPR) * display_scale; DPR-invariant.
    Ok(crate::editor::renderer::MathRender {
        handle: Handle::from_bytes(bytes),
        width: (w as f32 / device_pixel_ratio) * display_scale,
        height: (h as f32 / device_pixel_ratio) * display_scale,
    })
}

/// `path` with `.` and `..` resolved without touching the disk, so an image
/// link like `../img/a.png` compares equal to the file it names.
fn lexical(path: &std::path::Path) -> std::path::PathBuf {
    let mut out = std::path::PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// An image link that shows a region of a PDF page, rendered live.
pub(crate) fn is_pdf_crop(link: &str) -> bool {
    link.trim().starts_with("pdf://") && link.contains("crop=")
}

/// The folder images in `active_path` resolve against.
fn image_base(vault_root: &str, active_path: &str) -> Option<std::path::PathBuf> {
    std::path::Path::new(vault_root)
        .join(active_path)
        .parent()
        .map(std::path::Path::to_path_buf)
}

/// The file an image link points at: `<…>` (CommonMark's form for paths with
/// spaces) unwrapped and `%XX` escapes decoded.
pub(crate) fn image_link_path(link: &str) -> String {
    let link = link.trim();
    let link = link
        .strip_prefix('<')
        .and_then(|l| l.strip_suffix('>'))
        .unwrap_or(link);
    crate::platform::percent_decode(link)
}
