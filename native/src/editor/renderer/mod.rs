//! The markdown editor widget.
//!
//! [`Editor`] is a custom iced widget that lays out, paints and handles input
//! for a [`DocBuffer`] shown through its highlighted [`StyledLine`]s. The work
//! is split by concern:
//!
//! - `metrics`: layout constants that layout, painting and hit-testing must
//!   agree on
//! - `measure`: memoized text shaping
//! - `spans`: which spans reveal their markdown source while being edited
//! - `flow`: breaking a line into visual rows — the one wrapping implementation
//! - `glide`: the caret's glide between places and its blink
//! - `layout`: per-line heights and the height tree
//! - `caret`: mapping between source columns and visual positions
//! - `selection`: selection normalization and extraction
//! - `reveal`: telling the app exactly where the caret is, to scroll it into
//!   view
//! - `scroll`: horizontal scrolling of wide blocks (code, tables, math)
//! - `events`: mouse and keyboard handling
//! - `draw`: painting

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use iced::advanced::graphics::core::event::Event;
use iced::advanced::layout::{Layout, Limits, Node};
use iced::advanced::widget::{self, Widget};
use iced::advanced::{Clipboard, Shell, renderer};
use iced::{Element, Length, Rectangle, Size, keyboard, mouse};

use crate::editor::buffer::{DocBuffer, EditorCommand};
use crate::editor::highlight::StyledLine;
use crate::editor::layout_cache::LineHeightCache;
use crate::editor::layout_tree::HeightTree;

mod caret;
mod draw;
mod events;
mod flow;
mod glide;
mod layout;
mod measure;
mod metrics;
mod reveal;
mod scroll;
mod selection;
mod spans;

#[cfg(test)]
pub(crate) use layout::line_visual_y;
pub use reveal::{CaretView, Reveal};

/// Display-size boost applied to block (`$$`) math relative to inline math.
/// The rasterizer bakes this into the bitmap's device-pixel ratio (see
/// `render_latex_task`) so block math is displayed at exactly 1:1 device
/// pixels instead of being upscaled from a smaller bitmap.
pub const MATH_BLOCK_SCALE: f32 = 1.2;

/// Widget id of the note editor, for `iced::widget::operation::focus`: F6 into
/// the main region, or closing find, puts the keyboard back in the note.
pub const EDITOR_ID: &str = "md_editor_note";

/// A rendered equation. Two bitmaps are rasterized per TeX string: inline
/// (text style, as `$…$` sits in a line) and block (display style, as `$$…$$`
/// stands alone, `MATH_BLOCK_SCALE` larger). Each is rasterized for the size
/// it is drawn at, so it lands 1:1 on device pixels instead of being resampled
/// at a fractional ratio (which blurs thin strokes). `width`/`height` are the
/// inline layout size; `block_width`/`block_height` the block's, scale included.
#[derive(Debug, Clone)]
pub struct MathRender {
    pub inline_handle: iced::widget::image::Handle,
    pub block_handle: iced::widget::image::Handle,
    pub width: f32,
    pub height: f32,
    pub block_width: f32,
    pub block_height: f32,
    pub has_inline: bool,
    pub has_block: bool,
}

impl MathRender {
    /// Merge newly rendered style(s) from `other` into `self`, preserving
    /// whichever style was already cached.
    pub fn merge(&mut self, other: Self) {
        if other.has_inline {
            self.inline_handle = other.inline_handle;
            self.width = other.width;
            self.height = other.height;
            self.has_inline = true;
        }
        if other.has_block {
            self.block_handle = other.block_handle;
            self.block_width = other.block_width;
            self.block_height = other.block_height;
            self.has_block = true;
        }
    }

    /// A render whose block form is its inline form scaled by
    /// `MATH_BLOCK_SCALE` (tests and previews with stand-in bitmaps).
    #[cfg(test)]
    pub fn uniform(
        inline_handle: iced::widget::image::Handle,
        block_handle: iced::widget::image::Handle,
        width: f32,
        height: f32,
    ) -> Self {
        Self {
            inline_handle,
            block_handle,
            width,
            height,
            block_width: width * MATH_BLOCK_SCALE,
            block_height: height * MATH_BLOCK_SCALE,
            has_inline: true,
            has_block: true,
        }
    }
}

/// Decoded images keyed by path: handle plus natural width and height.
pub type ImageCache = HashMap<String, (iced::widget::image::Handle, f32, f32)>;

/// Rasterized equations keyed by their trimmed TeX source.
pub type MathCache = HashMap<String, MathRender>;

/// Renderer capability needed to measure text.
trait Measure: iced::advanced::text::Renderer<Font = iced::Font> {}
impl<T: iced::advanced::text::Renderer<Font = iced::Font>> Measure for T {}

/// Renderer capability needed to paint the editor.
trait Paint: Measure + iced::advanced::image::Renderer<Handle = iced::widget::image::Handle> {}
impl<T> Paint for T where
    T: Measure + iced::advanced::image::Renderer<Handle = iced::widget::image::Handle>
{
}

pub struct Editor<'a, Message> {
    buffer: &'a DocBuffer,
    lines: &'a [StyledLine],
    image_cache: &'a ImageCache,
    math_cache: &'a MathCache,
    drifted_crops: &'a HashSet<String>,
    search_query: &'a str,
    search_regex: bool,
    search_match_case: bool,
    active_search_match: Option<(usize, usize)>,
    /// Device pixels per logical unit; used to snap rendered math bitmaps to
    /// the device-pixel grid so 1-px glyph strokes don't straddle two pixels.
    scale_factor: f32,
    on_command: Box<dyn Fn(EditorCommand) -> Message + 'a>,
    on_pointer_command: Box<dyn Fn(EditorCommand) -> Message + 'a>,
    on_link_click: Box<dyn Fn(String) -> Message + 'a>,
    on_checkbox_toggle: Box<dyn Fn(usize) -> Message + 'a>,
    /// Ctrl+V: when set, the app handles pasting (images, files); otherwise
    /// the widget inserts clipboard text itself.
    on_paste: Option<Box<dyn Fn() -> Message + 'a>>,
    /// The app's latest request to bring the caret into view.
    reveal_request: u64,
    on_caret_view: Option<Box<dyn Fn(CaretView) -> Message + 'a>>,
    /// Names the lines and the resources they show; see
    /// [`Editor::layout_revision`].
    layout_revision: Option<u64>,
    /// A completion popup is open: its navigation keys belong to the app.
    completion_open: bool,
    /// The id focus operations find this editor by (one per pane).
    id: widget::Id,
}

/// Everything a layout depends on: while it is unchanged, so is the layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LayoutKey {
    /// The app's revision of the lines, images and equations.
    revision: u64,
    lines: usize,
    /// Bits of the width laid out at.
    width: u32,
    focused: bool,
    cursor: (usize, usize),
}

impl widget::operation::Focusable for State {
    fn is_focused(&self) -> bool {
        self.is_focused
    }

    fn focus(&mut self) {
        self.is_focused = true;
    }

    /// Losing focus to another widget also ends a pointer selection in
    /// progress, as clicking outside the editor does.
    fn unfocus(&mut self) {
        self.is_focused = false;
        self.is_dragging = false;
    }
}

/// Widget state persisted across frames in the iced tree.
#[derive(Default)]
pub struct State {
    /// Height of the visible part of the document, for PageUp / PageDown.
    viewport_height: f32,
    /// The last press and how many presses in a row landed there (1–3), for
    /// double-click word and triple-click line selection.
    last_click: Option<(std::time::Instant, iced::Point)>,
    click_count: u8,
    /// A left-button drag is extending the pointer selection.
    is_dragging: bool,
    is_focused: bool,
    modifiers: keyboard::Modifiers,
    /// Pointer-driven selection, in (line, col). Takes precedence over the
    /// buffer's own selection when painting.
    selection_anchor: Option<(usize, usize)>,
    selection_focus: Option<(usize, usize)>,
    /// Horizontal scroll offset of each wide block, keyed by block id.
    block_scroll_x: HashMap<usize, f32>,
    horizontal_scroll_drag: Option<scroll::HorizontalScrollDrag>,
    /// Column-preserving x for repeated up/down movement.
    desired_visual_x: Option<f32>,
    /// Prefix sums of line heights, for O(log n) y ⇄ line lookups.
    layout_tree: HeightTree,
    line_height_cache: Vec<LineHeightCache>,
    last_layout_width: f32,
    /// `design::theme_revision` the line heights were measured at: a new body
    /// size or reading font changes every line's height.
    last_typography: u64,
    /// First and last line index of every code, table, math and quote block.
    block_ranges: HashMap<usize, (usize, usize)>,
    /// Per line, the caption band above its body and the gutter below it, as
    /// decided by the last layout. Painting and hit testing read these rather
    /// than deriving them again.
    line_margins: Vec<layout::LineMargins>,
    /// The caret position the last layout saw, to react only when it moves.
    last_caret: Option<(usize, usize)>,
    /// The last reveal request answered.
    revealed_request: u64,
    caret_motion: glide::CaretMotion,
    /// What the last layout was keyed on, and the height it produced.
    laid_out: Option<(LayoutKey, f32)>,
}

impl<'a, Message> Editor<'a, Message> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        buffer: &'a DocBuffer,
        lines: &'a [StyledLine],
        image_cache: &'a ImageCache,
        math_cache: &'a MathCache,
        on_command: impl Fn(EditorCommand) -> Message + 'a,
        on_pointer_command: impl Fn(EditorCommand) -> Message + 'a,
        on_link_click: impl Fn(String) -> Message + 'a,
        on_checkbox_toggle: impl Fn(usize) -> Message + 'a,
    ) -> Self {
        static EMPTY_DRIFTED: OnceLock<HashSet<String>> = OnceLock::new();
        Self {
            buffer,
            lines,
            image_cache,
            math_cache,
            drifted_crops: EMPTY_DRIFTED.get_or_init(HashSet::new),
            search_query: "",
            search_regex: false,
            search_match_case: false,
            active_search_match: None,
            scale_factor: 1.0,
            on_command: Box::new(on_command),
            on_pointer_command: Box::new(on_pointer_command),
            on_link_click: Box::new(on_link_click),
            on_checkbox_toggle: Box::new(on_checkbox_toggle),
            on_paste: None,
            reveal_request: 0,
            on_caret_view: None,
            layout_revision: None,
            completion_open: false,
            id: widget::Id::new(EDITOR_ID),
        }
    }

    /// The id focus operations find this editor by; [`EDITOR_ID`] if unset.
    pub fn id(mut self, id: widget::Id) -> Self {
        self.id = id;
        self
    }

    /// While a completion popup is open, leave ↑ ↓ Enter Tab Escape to the
    /// app, which drives the popup with them.
    pub fn completion_open(mut self, open: bool) -> Self {
        self.completion_open = open;
        self
    }

    /// Hand Ctrl+V to the app instead of inserting clipboard text here.
    pub fn on_paste(mut self, on_paste: impl Fn() -> Message + 'a) -> Self {
        self.on_paste = Some(Box::new(on_paste));
        self
    }

    pub fn search(
        mut self,
        query: &'a str,
        regex: bool,
        match_case: bool,
        active_match: Option<(usize, usize)>,
    ) -> Self {
        self.search_query = query;
        self.search_regex = regex;
        self.search_match_case = match_case;
        self.active_search_match = active_match;
        self
    }

    pub fn scale_factor(mut self, factor: f32) -> Self {
        self.scale_factor = factor.max(1.0);
        self
    }

    pub fn drifted_crops(mut self, drifted: &'a HashSet<String>) -> Self {
        self.drifted_crops = drifted;
        self
    }

    /// Promise that the lines and the image and math caches stay the same for
    /// as long as `revision` does. Layout is then skipped while nothing else
    /// it depends on — width, focus, the caret — changes either, so frames
    /// that only scroll or animate cost nothing per line.
    pub fn layout_revision(mut self, revision: u64) -> Self {
        self.layout_revision = Some(revision);
        self
    }

    /// Answer reveal request `request` — a number the app bumps whenever the
    /// caret should be brought into view — with where the caret is.
    pub fn reveal_caret(
        mut self,
        request: u64,
        on_view: impl Fn(CaretView) -> Message + 'a,
    ) -> Self {
        self.reveal_request = request;
        self.on_caret_view = Some(Box::new(on_view));
        self
    }

    /// Block id of the line holding the caret.
    fn active_block_id(&self) -> Option<usize> {
        self.lines.get(self.buffer.cursor_line).map(|l| l.block_id)
    }

    /// The caret column if the caret is on `line_idx` and `focused` holds.
    fn active_col(&self, line_idx: usize, focused: bool) -> Option<usize> {
        (focused && line_idx == self.buffer.cursor_line).then_some(self.buffer.cursor_col)
    }

    /// Whether `line` belongs to the code, math or table block holding the
    /// caret, in which case the whole block shows its markdown source.
    fn is_block_editing(&self, line: &StyledLine, focused: bool) -> bool {
        spans::is_block_editing_line(line, self.active_block_id(), focused)
    }
}

impl<'a, Message, Theme, R> Widget<Message, Theme, R> for Editor<'a, Message>
where
    R: renderer::Renderer
        + iced::advanced::text::Renderer<Font = iced::Font>
        + iced::advanced::image::Renderer<Handle = iced::widget::image::Handle>,
{
    fn tag(&self) -> widget::tree::Tag {
        widget::tree::Tag::of::<State>()
    }

    fn state(&self) -> widget::tree::State {
        widget::tree::State::new(State::default())
    }

    fn size(&self) -> Size<Length> {
        // The height is only known once laid out at the width the widget gets.
        Size {
            width: Length::Fill,
            height: Length::Shrink,
        }
    }

    fn operate(
        &mut self,
        tree: &mut widget::Tree,
        layout: Layout<'_>,
        _renderer: &R,
        operation: &mut dyn widget::Operation,
    ) {
        let state = tree.state.downcast_mut::<State>();
        operation.focusable(Some(&self.id), layout.bounds(), state);
    }

    fn layout(&mut self, tree: &mut widget::Tree, _renderer: &R, limits: &Limits) -> Node {
        let state = tree.state.downcast_mut::<State>();
        let max_width = limits.max().width.min(metrics::max_content_width());
        let key = self.layout_revision.map(|revision| LayoutKey {
            revision,
            lines: self.lines.len(),
            width: max_width.to_bits(),
            focused: state.is_focused,
            cursor: (self.buffer.cursor_line, self.buffer.cursor_col),
        });
        let height = match state.laid_out {
            Some((last, height)) if key == Some(last) => height,
            _ => {
                let height = self.layout_lines::<R>(state, max_width);
                state.laid_out = key.map(|key| (key, height));
                height
            }
        };
        Node::new(limits.resolve(Length::Fill, Length::Fixed(height), Size::ZERO))
    }

    fn draw(
        &self,
        tree: &widget::Tree,
        renderer: &mut R,
        _theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State>();
        self.draw_document(state, renderer, layout.bounds(), *viewport);
    }

    fn update(
        &mut self,
        tree: &mut widget::Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &R,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        state.viewport_height = viewport.height;
        if let Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            self.report_caret::<R>(state, layout.bounds(), *viewport, shell);
            let place = self.caret_place::<R>(state, layout.bounds(), *viewport);
            // Frames only while the caret moves or fades; none once it rests.
            match state.caret_motion.advance(*now, place) {
                glide::NextFrame::Now => shell.request_redraw(),
                glide::NextFrame::At(at) => shell.request_redraw_at(at),
                glide::NextFrame::Never => {}
            }
        }
        let bounds = metrics::content_bounds(layout.bounds());
        self.on_event::<R>(state, event, bounds, cursor, clipboard, shell);
    }

    fn mouse_interaction(
        &self,
        tree: &widget::Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &R,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<State>();
        let bounds = metrics::content_bounds(layout.bounds());
        self.interaction::<R>(state, bounds, cursor)
    }
}

impl<'a, Message, Theme, R> From<Editor<'a, Message>> for Element<'a, Message, Theme, R>
where
    R: renderer::Renderer
        + iced::advanced::text::Renderer<Font = iced::Font>
        + iced::advanced::image::Renderer<Handle = iced::widget::image::Handle>,
    Message: 'a,
{
    fn from(editor: Editor<'a, Message>) -> Self {
        Self::new(editor)
    }
}

#[cfg(test)]
pub(crate) mod testing;

#[cfg(test)]
mod properties;

#[cfg(test)]
mod tests;
