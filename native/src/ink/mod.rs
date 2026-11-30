//! Handwritten notes.
//!
//! Pen pressure is captured below iced, which discards it: from the pointer
//! input stack on Windows (`pen_win`) and the Wayland tablet protocol on Linux
//! (`pen_wayland`). Everything above the capture layer is platform neutral, so
//! the surface still works with a mouse anywhere the app builds.
//!
//! The pieces:
//!
//! * [`stroke`] — pure geometry: smoothing raw samples, turning a pressure
//!   path into a fillable outline.
//! * [`document`] — the strokes on a page, undo/redo, and the file format.
//! * [`pen`] — sample types and the stream feeding captured input to the app.
//! * [`canvas`] — the iced drawing surface.

pub mod backdrop;
pub mod camera;
pub mod canvas;
pub mod document;
mod input;
pub mod pen;
pub mod radial;
pub mod raster;
pub mod snap;
pub mod stroke;
pub mod svg;

#[cfg(windows)]
mod pen_win;

#[cfg(target_os = "linux")]
mod pen_wayland;

use std::sync::Mutex;

use iced::{Color, Rectangle};

use document::{InkDocument, InkStroke};
use pen::{PenPhase, PenSample};
use stroke::{InkPoint, StrokeOptions, Vec2};

/// File extension for new handwritten pages and sketches stored in the vault.
pub const INK_EXTENSION: &str = "ink.svg";

fn ends_with_ascii_ci(s: &str, suffix: &[u8]) -> bool {
    s.len() >= suffix.len() && s.as_bytes()[s.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

/// Whether `path` uses the dual-mode `.ink.svg` format (any case).
pub fn is_ink_svg_path(path: &str) -> bool {
    let name = std::path::Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path);
    ends_with_ascii_ci(name, b".ink.svg")
}

/// Whether `path` is any handwritten sketch page (`.ink.svg` or legacy `.ink`).
pub fn is_sketch_path(path: &str) -> bool {
    let name = std::path::Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path);
    is_ink_svg_path(name) || ends_with_ascii_ci(name, b".ink")
}

/// How often a page with unsaved strokes is written back. Pages used to be
/// saved only on Ctrl+S, so quitting lost whatever was drawn since.
pub const INK_AUTOSAVE_DELAY: std::time::Duration = std::time::Duration::from_secs(1);

/// How close a stroke must pass to the eraser, in logical pixels, to be taken.
const ERASER_RADIUS: f32 = 9.0;

/// Writing closer than this to the bottom of the surface pulls the page up.
///
/// Handwriting runs out of room constantly; without this you stop mid-sentence
/// to pan. Keeping the nib pinned at this line is what "scroll while writing"
/// means in every note app that has it.
const ADVANCE_MARGIN: f32 = 120.0;

/// What the pen does on the surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Pen,
    /// Translucent, uniform-width, and drawn behind writing so it never
    /// obscures it — the convention every note app follows.
    Highlighter,
    Eraser,
    /// Circle strokes to select them, then drag to move or delete.
    Lasso,
}

/// Pen pressure response curve presets for Wayland/Windows tablets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PressureCurve {
    /// Light touch reaches full width quickly (`p^0.7`).
    Soft,
    /// Unmodified hardware pressure (`p`).
    #[default]
    Linear,
    /// Requires firmer pressure for thick strokes (`p^1.5`).
    Firm,
}

impl PressureCurve {
    pub const ALL: [(&'static str, PressureCurve); 3] = [
        ("Soft", PressureCurve::Soft),
        ("Linear", PressureCurve::Linear),
        ("Firm", PressureCurve::Firm),
    ];

    pub fn apply(self, pressure: f32) -> f32 {
        let p = pressure.clamp(0.0, 1.0);
        match self {
            PressureCurve::Soft => p.powf(0.7),
            PressureCurve::Linear => p,
            PressureCurve::Firm => p.powf(1.5),
        }
    }
}

/// How much of a stroke the eraser takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EraserMode {
    /// Rub out only the part under the tip, splitting what is left.
    #[default]
    Partial,
    /// Take the whole stroke at a touch. Faster for clearing a word.
    Stroke,
}

/// Opacity of highlighter ink. Low enough that writing stays readable through
/// it, high enough to register as a highlight.
pub const HIGHLIGHTER_ALPHA: f32 = 0.32;

/// Highlighters are much broader than pens — that is what makes them read as
/// highlighting rather than as a thick pen.
pub const HIGHLIGHTER_SIZE: f32 = 20.0;

/// Render options for a stroke of the given kind.
///
/// A highlighter ignores pressure and tapering: a real one lays down a flat
/// band of constant width, and mimicking that is what stops it looking like a
/// fat pen.
pub fn options_for(kind: document::StrokeKind, base: StrokeOptions) -> StrokeOptions {
    match kind {
        document::StrokeKind::Pen => base,
        // Smoothing is inherited; only the pressure response changes.
        document::StrokeKind::Highlighter => StrokeOptions {
            thinning: 0.0,
            taper_start: 0.0,
            taper_end: 0.0,
            ..base
        },
    }
}

/// Pen widths offered in the toolbar, in logical pixels at full pressure.
pub const SIZE_PRESETS: [(&str, f32); 4] = [("XS", 1.6), ("S", 3.2), ("M", 5.5), ("L", 9.0)];

/// Highlighter widths. Broader across the board — a highlighter narrower than
/// the text it covers reads as a mistake.
pub const HIGHLIGHTER_SIZE_PRESETS: [(&str, f32); 3] = [("S", 14.0), ("M", 20.0), ("L", 30.0)];

/// Whether two colours are the same swatch.
///
/// Compared with a tolerance rather than `==`: presets are authored as `f32`
/// literals while theme colours come from 8-bit values, so exact equality can
/// leave the active swatch silently unhighlighted. The tolerance is just under
/// one 8-bit step, so distinct presets never collide.
pub fn same_color(a: Color, b: Color) -> bool {
    const EPSILON: f32 = 1.0 / 255.0;
    (a.r - b.r).abs() < EPSILON && (a.g - b.g).abs() < EPSILON && (a.b - b.b).abs() < EPSILON
}

/// Whether `c` is the theme-adaptive neutral ink (drawn in either Dark or Light mode).
pub(crate) fn is_neutral_color(c: [f32; 4]) -> bool {
    let color = Color::from_rgba(c[0], c[1], c[2], c[3]);
    same_color(color, COLOR_PRESETS[0].1)
        || same_color(color, crate::design::palette::INK_ON_LIGHT)
        || same_color(color, crate::design::palette::INK_ON_DARK)
}

/// Ink colours offered in the toolbar. Tuned for the dark theme.
pub const COLOR_PRESETS: [(&str, Color); 6] = [
    ("Ink", Color::from_rgb(0.89, 0.90, 0.93)),
    ("Amber", Color::from_rgb(0.98, 0.75, 0.35)),
    ("Rose", Color::from_rgb(0.93, 0.49, 0.47)),
    ("Mint", Color::from_rgb(0.55, 0.85, 0.72)),
    ("Sky", Color::from_rgb(0.48, 0.72, 0.95)),
    ("Violet", Color::from_rgb(0.72, 0.62, 0.95)),
];

/// Where the ink surface sits inside the window, in logical pixels.
///
/// Pen samples bypass iced entirely — they are read in the window procedure
/// and arrive in window-client coordinates — so something has to translate
/// them into surface-local space. The surface itself is the only place that
/// reliably knows its own position, so it records it on each draw and the
/// mapping below reads it back.
static VIEWPORT: Mutex<Option<Rectangle>> = Mutex::new(None);

/// Window scale factor, mirrored here so the pen hook — which sees only
/// physical pixels and cannot reach app state — can convert into the logical
/// coordinates the viewport is recorded in. Stored as bits because `f32` has
/// no atomic type.
static SCALE_FACTOR: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(1.0f32.to_bits());

pub(crate) fn set_viewport(bounds: Rectangle) {
    if let Ok(mut viewport) = VIEWPORT.lock() {
        *viewport = Some(bounds);
    }
}

pub fn set_scale_factor(factor: f32) {
    SCALE_FACTOR.store(factor.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

/// The ink window's scale factor, which pen samples are converted with.
pub(crate) fn scale_factor() -> f32 {
    f32::from_bits(SCALE_FACTOR.load(std::sync::atomic::Ordering::Relaxed)).max(0.001)
}

fn viewport() -> Option<Rectangle> {
    VIEWPORT.lock().ok().and_then(|viewport| *viewport)
}

/// Whether a window-client point, in **physical** pixels, lands on the ink
/// surface.
///
/// The pen hook claims input only inside this rect. Everywhere else — the
/// toolbar, the sidebar — pen messages fall through to the normal event path
/// so the pen can press buttons exactly like a mouse. Without this the pen can
/// draw but cannot change tools, which makes the toolbar useless to the very
/// device the feature exists for.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))] // used by the pen hooks
pub(crate) fn client_point_is_on_canvas(x: f32, y: f32) -> bool {
    viewport().is_some_and(|bounds| point_is_on_canvas(x, y, bounds, scale_factor()))
}

/// The hit test itself, taking its inputs explicitly so it can be exercised
/// without touching the process-wide viewport and scale factor.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))] // used by the pen hooks
fn point_is_on_canvas(x: f32, y: f32, bounds: Rectangle, scale: f32) -> bool {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let (x, y) = (x / scale, y / scale);

    x >= bounds.x && y >= bounds.y && x <= bounds.x + bounds.width && y <= bounds.y + bounds.height
}

/// Map a captured pen sample into surface-local logical coordinates.
///
/// `reject_outside` is set for the sample that starts a stroke, so a pen that
/// lands on the toolbar does not begin drawing. Later samples pass through
/// unchecked — a stroke that runs off the edge should keep its shape rather
/// than kinking at the boundary.
fn map_to_canvas(sample: &PenSample, scale_factor: f32, reject_outside: bool) -> Option<Vec2> {
    let bounds = viewport()?;
    let scale = if scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };

    let x = sample.x / scale - bounds.x;
    let y = sample.y / scale - bounds.y;

    if reject_outside && (x < 0.0 || y < 0.0 || x > bounds.width || y > bounds.height) {
        return None;
    }

    Some(Vec2::new(x, y))
}

/// Everything the handwriting surface needs to live in the app.
pub struct InkState {
    /// Whether the surface is on screen. Drives pen capture: while false, pen
    /// input falls through to the rest of the app as ordinary mouse input.
    visible: bool,
    pub tool: Tool,
    pub eraser_mode: EraserMode,
    pub pressure_curve: PressureCurve,
    pub options: StrokeOptions,
    pub color: Color,
    /// Highlighter width, kept separate so switching tools does not clobber
    /// the pen's width and vice versa.
    pub highlighter_size: f32,
    pub highlighter_color: Color,
    pub document: InkDocument,
    /// Retained geometry for finished strokes; cleared whenever the document
    /// changes so the next draw rebuilds it.
    pub cache: iced::widget::canvas::Cache,
    /// Vault-relative path this page is stored at, once saved.
    pub path: Option<String>,
    /// Unsaved changes.
    pub dirty: bool,
    /// The last save failure, so a failing autosave reports once rather than
    /// every second.
    pub last_save_error: Option<String>,

    /// Pan and zoom onto the page. Strokes are stored in page coordinates, so
    /// this only affects how they are drawn and where input lands.
    pub camera: camera::Camera,

    /// The stroke currently being drawn, in **page** coordinates.
    live: Vec<InkPoint>,
    /// Screen position of the live stroke's latest sample, for the page
    /// advance applied when it ends.
    last_screen: Option<Vec2>,
    drawing: bool,
    erasing: bool,

    /// Where the pen is hovering, in surface-local screen pixels, when it is
    /// in range but not touching.
    hover: Option<Vec2>,
    /// The pen in range would erase: its eraser end, or the erase button held.
    pen_eraser: bool,
    /// The radial menu, while it is open.
    radial: Option<radial::RadialMenu>,

    /// Lasso being drawn, in page coordinates.
    lasso: Vec<Vec2>,
    /// Indices of the currently selected strokes, in z-order.
    selection: Vec<usize>,
    /// Page-space origin of an in-progress selection drag, and how far it has
    /// moved so far. The move is applied incrementally so the strokes track
    /// the pen, then recorded once on release as a single undoable step.
    drag_from: Option<Vec2>,
    drag_total: Vec2,
    /// Page-space anchor and timestamp of the latest stillness window during a
    /// pen stroke, for hold-to-snap (~280 ms dwell).
    dwell_anchor: Option<(Vec2, std::time::Instant)>,
}

impl Default for InkState {
    fn default() -> Self {
        Self::new()
    }
}

impl InkState {
    pub fn new() -> Self {
        Self {
            visible: false,
            tool: Tool::Pen,
            eraser_mode: EraserMode::default(),
            pressure_curve: PressureCurve::default(),
            options: StrokeOptions::default(),
            // Start on a real swatch so the palette shows a selection from the
            // first frame.
            color: COLOR_PRESETS[0].1,
            highlighter_size: HIGHLIGHTER_SIZE,
            highlighter_color: COLOR_PRESETS[1].1,
            document: InkDocument::new(),
            cache: iced::widget::canvas::Cache::new(),
            path: None,
            dirty: false,
            last_save_error: None,
            camera: camera::Camera::new(),
            live: Vec::new(),
            last_screen: None,
            drawing: false,
            erasing: false,
            hover: None,
            pen_eraser: false,
            radial: None,
            lasso: Vec::new(),
            selection: Vec::new(),
            drag_from: None,
            drag_total: Vec2::new(0.0, 0.0),
            dwell_anchor: None,
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// Show or hide the surface, starting or stopping pen capture with it.
    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        pen::set_capturing(visible);
        if !visible {
            // Don't leave a half-drawn stroke behind when the surface is
            // dismissed mid-stroke.
            self.cancel_stroke();
        }
    }

    /// Eraser radius in **page** units.
    ///
    /// The tip is a fixed size on screen — like a physical eraser held against
    /// the display — so its reach across the page shrinks as you zoom in. This
    /// is what keeps the ring drawn at [`ERASER_RADIUS`] screen pixels honest
    /// about what it will take.
    pub fn eraser_radius(&self) -> f32 {
        ERASER_RADIUS / self.camera.zoom.max(0.001)
    }

    /// Eraser radius in screen pixels, for drawing the cursor ring.
    pub fn eraser_screen_radius(&self) -> f32 {
        ERASER_RADIUS
    }

    pub fn live_points(&self) -> &[InkPoint] {
        &self.live
    }

    /// Whether a stroke is being laid down right now.
    pub fn is_drawing(&self) -> bool {
        self.drawing
    }

    /// The lasso currently being drawn, in page coordinates.
    pub fn lasso(&self) -> &[Vec2] {
        &self.lasso
    }

    /// Indices of the selected strokes, in z-order.
    pub fn selection(&self) -> &[usize] {
        &self.selection
    }

    pub fn has_selection(&self) -> bool {
        !self.selection.is_empty()
    }

    /// Drop the selection and any half-drawn lasso.
    pub fn clear_selection(&mut self) -> bool {
        let had = !self.selection.is_empty() || !self.lasso.is_empty();
        self.selection.clear();
        self.lasso.clear();
        self.drag_from = None;
        had
    }

    /// Delete the selected strokes.
    pub fn delete_selection(&mut self) -> bool {
        if self.selection.is_empty() {
            return false;
        }
        let removed = self.document.remove_strokes(&self.selection);
        self.selection.clear();
        self.lasso.clear();
        if removed {
            self.invalidate();
        }
        removed
    }

    /// Page-space bounding box enclosing the selection, as `(min, max)`.
    pub fn selection_bounds(&self) -> Option<(Vec2, Vec2)> {
        let mut bounds: Option<(Vec2, Vec2)> = None;
        for &index in &self.selection {
            let Some(stroke) = self.document.strokes().get(index) else {
                continue;
            };
            let Some(stroke_box) = stroke.path_bounds() else {
                continue;
            };
            bounds = Some(match bounds {
                None => stroke_box,
                Some((min, max)) => (
                    Vec2::new(min.x.min(stroke_box.0.x), min.y.min(stroke_box.0.y)),
                    Vec2::new(max.x.max(stroke_box.1.x), max.y.max(stroke_box.1.y)),
                ),
            });
        }
        bounds
    }

    /// Whether a page point falls inside the selection's bounding box.
    /// Used to decide between dragging the selection and starting a new lasso.
    fn selection_contains(&self, point: Vec2) -> bool {
        // A little slack so grabbing near the edge of thin strokes still works.
        let pad = self.eraser_radius();
        self.selection_bounds().is_some_and(|(min, max)| {
            point.x >= min.x - pad
                && point.x <= max.x + pad
                && point.y >= min.y - pad
                && point.y <= max.y + pad
        })
    }

    /// Shift the view. Returns whether anything moved.
    pub fn pan_by(&mut self, delta: Vec2) -> bool {
        if delta.x == 0.0 && delta.y == 0.0 {
            return false;
        }
        self.camera.pan_by(delta);
        // Geometry is cached with the transform baked in, so a moved view has
        // to be re-tessellated.
        self.cache.clear();
        true
    }

    /// Zoom in or out about the middle of the surface.
    ///
    /// The toolbar's zoom buttons go through here rather than the wheel path:
    /// a pen has no scroll wheel, so buttons are the only way to zoom without
    /// putting it down.
    pub fn zoom_step(&mut self, notches: f32) -> bool {
        let centre = viewport()
            .map(|bounds| Vec2::new(bounds.width * 0.5, bounds.height * 0.5))
            .unwrap_or(Vec2::new(0.0, 0.0));
        self.zoom_by_wheel(centre, notches)
    }

    /// Zoom about a screen-space anchor. Returns whether the zoom changed.
    pub fn zoom_by_wheel(&mut self, anchor: Vec2, notches: f32) -> bool {
        if self.camera.zoom_by_wheel(anchor, notches) {
            self.cache.clear();
            true
        } else {
            false
        }
    }

    pub fn reset_view(&mut self) -> bool {
        if self.camera.is_identity() {
            return false;
        }
        self.camera.reset();
        self.cache.clear();
        true
    }

    pub fn undo(&mut self) -> bool {
        let changed = self.document.undo();
        if changed {
            self.selection.clear();
            self.invalidate();
        }
        changed
    }

    pub fn redo(&mut self) -> bool {
        let changed = self.document.redo();
        if changed {
            self.selection.clear();
            self.invalidate();
        }
        changed
    }

    pub fn clear(&mut self) -> bool {
        let changed = self.document.clear();
        if changed {
            self.selection.clear();
            self.invalidate();
        }
        changed
    }

    /// Replace the page with a loaded document.
    pub fn load(&mut self, document: InkDocument, path: Option<String>) {
        self.document = document;
        self.path = path;
        self.dirty = false;
        self.cancel_stroke();
        self.selection.clear();
        self.camera.reset();
        self.cache.clear();
    }

    /// Mark the rendered page stale and the document unsaved.
    fn invalidate(&mut self) {
        self.cache.clear();
        self.dirty = true;
    }
}

fn rgba(color: Color) -> [f32; 4] {
    [color.r, color.g, color.b, color.a]
}

/// Absolute path of a vault-relative ink page, with the usual traversal check.
fn resolve(vault_root: &str, rel_path: &str) -> Result<std::path::PathBuf, String> {
    md_editor_core::vault::resolve_vault_path_checked(std::path::Path::new(vault_root), rel_path)
        .map_err(String::from)
}

/// Write a page to the vault.
///
/// Deliberately bypasses `vault::save_file`: that mirrors content into the
/// full-text search index, and a page of stroke coordinates would only
/// pollute search results. It still goes through the vault's atomic writer,
/// so a crash mid-save never leaves a truncated page.
pub fn save_to_vault(
    vault_root: &str,
    rel_path: &str,
    document: &InkDocument,
) -> Result<(), String> {
    let path = resolve(vault_root, rel_path)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create {}: {e}", parent.display()))?;
    }
    let content = if is_ink_svg_path(rel_path) {
        svg::to_svg(document)?
    } else {
        document.to_json()?
    };
    md_editor_core::vault::write_file(&path, &content).map_err(String::from)
}

/// Whether a vault-relative page path is already taken on disk.
pub fn page_exists(vault_root: &str, rel_path: &str) -> bool {
    resolve(vault_root, rel_path).is_ok_and(|path| path.exists())
}

/// Read a page back from the vault.
pub fn load_from_vault(vault_root: &str, rel_path: &str) -> Result<InkDocument, String> {
    let path = resolve(vault_root, rel_path)?;
    let raw = std::fs::read_to_string(&path)
        .map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
    if is_ink_svg_path(rel_path) || raw.trim_start().starts_with('<') {
        svg::from_svg(&raw)
    } else {
        InkDocument::from_json(&raw)
    }
}

#[cfg(test)]
mod tests;
