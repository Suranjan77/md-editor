//! Markdown → styled lines, kept in step with edits incrementally. Inline parsing in `inline`, code in `code`.

use iced::Color;
use std::sync::OnceLock;
use syntect::highlighting::{HighlightIterator, HighlightState, Highlighter};
use syntect::parsing::{ParseState, ScopeStack};

mod callout;
pub use callout::Callout;
mod code;
mod decorate;
mod inline;
mod tags;

use code::*;
#[cfg(test)]
use decorate::block_kind;
use decorate::decorate;
use inline::*;

/// A styled text span for rendering.
#[derive(Debug, Clone, PartialEq)]
pub struct StyledSpan {
    /// The raw markdown source text for this span.
    pub text: String,
    /// Text to display in preview/rendered mode. If `None`, uses `text`.
    /// Set to `Some("")` to hide syntax markers like `**`, `#`, `$`, etc.
    pub display_text: Option<String>,
    pub color: Color,
    pub bold: bool,
    pub italic: bool,
    /// `~~struck~~` text: drawn with a line through it.
    pub strikethrough: bool,
    pub font_size: f32,
    pub is_code: bool,
    pub is_link: bool,
    pub link_target: Option<String>,
    pub is_heading: bool,
    pub heading_level: u8,
    pub is_checkbox: bool,
    pub is_checked: bool,
    /// The marker that starts a list item — bullet, number or checkbox.
    /// Wrapped rows of the item hang indented past it.
    pub is_list_marker: bool,
    pub is_rule: bool,
    pub is_image: bool,
    pub image_path: Option<String>,
    /// Alt text for images, used for caption rendering.
    pub image_alt: Option<String>,
    pub is_math: bool,
    /// True if this span is a syntax marker (**, `, $, etc.) that should
    /// be hidden in preview mode.
    pub is_syntax: bool,
    /// Unique HTML-like identifier for this span.
    pub id: Option<String>,
}

impl StyledSpan {
    pub fn plain(text: &str) -> Self {
        Self {
            text: text.to_string(),
            display_text: None,
            color: crate::design::tokens().doc_text,
            bold: false,
            italic: false,
            strikethrough: false,
            font_size: 17.0,
            is_code: false,
            is_link: false,
            link_target: None,
            is_heading: false,
            heading_level: 0,
            is_checkbox: false,
            is_checked: false,
            is_list_marker: false,
            is_rule: false,
            is_image: false,
            image_path: None,
            image_alt: None,
            is_math: false,
            is_syntax: false,
            id: None,
        }
    }

    /// Create a syntax-marker span that is hidden in preview mode.
    fn syntax(text: &str, color: Color, font_size: f32) -> Self {
        Self {
            text: text.to_string(),
            display_text: Some(String::new()),
            color,
            is_syntax: true,
            font_size,
            ..Self::plain("")
        }
    }

    /// Get the text to display based on editing mode.
    pub fn visible_text(&self, editing: bool) -> &str {
        if editing {
            &self.text
        } else if let Some(ref dt) = self.display_text {
            dt.as_str()
        } else {
            &self.text
        }
    }
}

/// A line of styled spans for the editor to render.
#[derive(Debug, Clone, PartialEq)]
pub struct StyledLine {
    pub spans: Vec<StyledSpan>,
    pub is_code_block: bool,
    pub is_math_block: bool,
    pub code_block_lang: Option<String>,
    pub is_blockquote: bool,
    /// Set on the quote line that opens a `> [!type] Title` callout; the
    /// quote run it starts is framed in the callout's colour.
    pub callout: Option<Callout>,
    /// Groups consecutive lines into blocks (code blocks, math blocks).
    /// Lines in the same block share the same `block_id`.
    /// Regular lines each get their own unique block_id.
    pub block_id: usize,
    /// True if this line is a fence line (```` ``` ```` or `$$`) — hidden in preview mode.
    pub is_block_fence: bool,
    pub is_table_row: bool,
    pub table_cells: Vec<Vec<StyledSpan>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MathBlockEnd {
    Dollars,
    Bracket,
    Environment(String),
}

impl StyledLine {
    pub fn new() -> Self {
        Self {
            spans: Vec::new(),
            is_code_block: false,
            is_math_block: false,
            code_block_lang: None,
            is_blockquote: false,
            callout: None,
            block_id: 0,
            is_block_fence: false,
            is_table_row: false,
            table_cells: Vec::new(),
        }
    }
}

/// The multi-line context a line is highlighted in: which fenced code block,
/// math block or table, if any, it continues.
///
/// A line's styling is a pure function of its text and this state. That is
/// what lets an edit re-highlight only the lines it can affect: once the state
/// entering an unchanged line matches the state it was highlighted with
/// before, it and everything after it are known to be unchanged.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LineState {
    /// Entering line 0 of a document whose `---` there opens YAML frontmatter
    /// that a later `---` / `...` closes ([`frontmatter_closes`]).
    opens_frontmatter: bool,
    /// The open code block is frontmatter: `---` / `...` closes it, not a fence.
    in_frontmatter: bool,
    code: Option<CodeState>,
    /// The delimiter that closes the open math block, if one is open.
    math_end: Option<MathBlockEnd>,
    in_table: bool,
}

/// Inside a fenced code block.
#[derive(Debug, Clone, PartialEq)]
struct CodeState {
    lang: Option<String>,
    /// Syntax highlighting state carried from line to line.
    syntax: Option<(ParseState, HighlightState)>,
}

/// What the document pass needs to know about a line's local result.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct BlockStep {
    /// How the line's spans present on their own, before any math block
    /// conceals them.
    presentation: Presentation,
    /// Blocks begun before the line takes its id.
    before: u8,
    /// The line opens a block that following lines continue.
    opens: bool,
    /// The line belongs to the open block rather than a block of its own.
    continues: bool,
    /// Blocks begun after the line.
    after: u8,
}

/// How a line that continues a block presents on its own. Only such lines
/// can share a math block's id and be concealed by it, and each is either
/// shown or concealed as a whole, which is what lets the document pass
/// restore it exactly.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Presentation {
    /// A line with its own block; never concealed by another.
    #[default]
    Own,
    /// All spans shown as their source.
    Shown,
    /// All spans concealed: fences and table separators.
    Concealed,
}

#[derive(Debug, Clone)]
struct LineSource {
    text: String,
    /// The state the line was highlighted in.
    entry: LineState,
    step: BlockStep,
}

/// A document's highlighted lines, kept exactly in step with its text.
///
/// [`Highlighted::update`] re-highlights from the first changed line only
/// until the block state converges with what was there before, then splices
/// the result in; the outcome is identical to highlighting from scratch.
#[derive(Debug, Clone, Default)]
pub struct Highlighted {
    pub lines: Vec<StyledLine>,
    sources: Vec<LineSource>,
    /// The state after the last line.
    end_state: LineState,
    /// Changes whenever `lines` does, and never repeats, even across
    /// instances: a revision names one set of lines.
    revision: u64,
    /// Theme the colours were chosen for; a switch re-highlights everything.
    theme: Option<crate::design::ActiveTheme>,
}

/// A revision no `Highlighted` has had before.
fn next_revision() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Highlighted {
    /// Identifies the current `lines`; see the field.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The theme the lines were coloured for (`None` before the first update).
    #[cfg(test)]
    pub fn theme(&self) -> Option<crate::design::ActiveTheme> {
        self.theme
    }

    #[cfg(test)]
    pub fn new(text: &str) -> Self {
        let mut highlighted = Self::default();
        highlighted.update(text);
        highlighted
    }

    /// Bring the lines in step with `text`. Returns the range of lines that
    /// were re-highlighted.
    #[cfg(test)]
    pub fn update(&mut self, text: &str) -> std::ops::Range<usize> {
        let normalized = text
            .split('\n')
            .map(|l| l.trim_end_matches('\r'))
            .collect::<Vec<_>>()
            .join("\n");
        self.update_rope(&ropey::Rope::from_str(&normalized))
    }

    /// Bring the lines in step with `rope` without allocating a whole-document
    /// `String`. Returns the range of lines that were re-highlighted.
    pub fn update_rope(&mut self, rope: &ropey::Rope) -> std::ops::Range<usize> {
        let theme = crate::design::active_theme();
        if self.theme != Some(theme) {
            *self = Self {
                theme: Some(theme),
                ..Self::default()
            };
        }
        let (old_n, new_n) = (self.sources.len(), rope.len_lines());
        let initial = LineState {
            opens_frontmatter: frontmatter_closes_rope(rope),
            ..LineState::default()
        };
        let restart = self
            .sources
            .first()
            .is_some_and(|first| first.entry != initial);

        let prefix = if restart || old_n == 0 {
            0
        } else {
            self.sources
                .iter()
                .zip(rope.lines())
                .take_while(|(source, slice)| rope_slice_eq(*slice, &source.text))
                .count()
        };
        let suffix = if old_n == 0 || prefix == old_n.min(new_n) {
            0
        } else {
            let max_suffix = old_n.min(new_n) - prefix;
            let mut s = 0;
            let mut rev = rope.lines_at(new_n);
            while s < max_suffix {
                let Some(slice) = rev.prev() else {
                    break;
                };
                if !rope_slice_eq(slice, &self.sources[old_n - 1 - s].text) {
                    break;
                }
                s += 1;
            }
            s
        };

        let mut state = match self.sources.get(prefix) {
            _ if prefix == 0 => initial,
            Some(source) => source.entry.clone(),
            None => self.end_state.clone(),
        };
        let mut lines = Vec::new();
        let mut sources = Vec::new();
        let mut i = prefix;
        let mut old_resume = old_n;
        let mut converged = false;
        for slice in rope.lines_at(prefix).take(new_n - prefix) {
            if i >= new_n - suffix {
                let old_i = i + old_n - new_n;
                if self.sources[old_i].entry == state {
                    old_resume = old_i;
                    converged = true;
                    break;
                }
            }
            let entry = state;
            let raw = rope_slice_cow(slice);
            let (line, exit, step) = highlight_with_state(&entry, &raw);
            lines.push(line);
            sources.push(LineSource {
                text: raw.into_owned(),
                entry,
                step,
            });
            state = exit;
            i += 1;
        }

        self.lines.splice(prefix..old_resume, lines);
        self.sources.splice(prefix..old_resume, sources);
        if !converged {
            self.end_state = state;
        }
        decorate(&mut self.lines, &self.sources);
        self.revision = next_revision();
        prefix..i
    }
}

fn rope_slice_eq(slice: ropey::RopeSlice<'_>, expected: &str) -> bool {
    if let Some(s) = slice.as_str() {
        return s.trim_end_matches(['\n', '\r']) == expected;
    }
    slice.to_string().trim_end_matches(['\n', '\r']) == expected
}

fn rope_slice_cow(slice: ropey::RopeSlice<'_>) -> std::borrow::Cow<'_, str> {
    match slice.as_str() {
        Some(s) => std::borrow::Cow::Borrowed(s.trim_end_matches(['\n', '\r'])),
        None => {
            std::borrow::Cow::Owned(slice.to_string().trim_end_matches(['\n', '\r']).to_string())
        }
    }
}

fn frontmatter_closes_rope(rope: &ropey::Rope) -> bool {
    let mut iter = rope.lines();
    let Some(first) = iter.next() else {
        return false;
    };
    if rope_slice_cow(first).trim_end() != "---" {
        return false;
    }
    iter.take(FRONTMATTER_MAX_LINES).any(|slice| {
        let line = rope_slice_cow(slice);
        let trimmed = line.trim_end();
        trimmed == "---" || trimmed == "..."
    })
}

/// Parse markdown text into styled lines for rendering.
#[cfg(test)]
pub fn highlight_markdown(text: &str) -> Vec<StyledLine> {
    Highlighted::new(text).lines
}

/// Lines searched for the end of YAML frontmatter; a `---` rule at the top of
/// a long note with no closing line within reach stays a rule.
const FRONTMATTER_MAX_LINES: usize = 200;

/// Whether `lines` start with YAML frontmatter: `---` alone on the first
/// line, closed by `---` or `...` alone on a later one.
#[cfg(test)]
fn frontmatter_closes(lines: &[&str]) -> bool {
    lines
        .first()
        .is_some_and(|line| line.trim_end_matches('\r').trim_end() == "---")
        && lines
            .iter()
            .skip(1)
            .take(FRONTMATTER_MAX_LINES)
            .any(|line| matches!(line.trim_end_matches('\r').trim_end(), "---" | "..."))
}

/// Highlight one raw line in `state`, returning the styled line, the state
/// after it, and how it steps block numbering.
fn highlight_with_state(state: &LineState, raw_line: &str) -> (StyledLine, LineState, BlockStep) {
    let raw_line = raw_line.trim_end_matches('\r');
    let trimmed = raw_line.trim();
    let mut state = state.clone();
    let mut step = BlockStep::default();

    // A table ends at the first line that isn't a row.
    if state.in_table && !trimmed.starts_with('|') {
        state.in_table = false;
    }

    // YAML frontmatter: a code block whose fences are `---` (and `...`).
    // Fed to the code fence logic as a `yaml` fence.
    if std::mem::take(&mut state.opens_frontmatter) {
        state.in_frontmatter = true;
        let sl = code_fence_line(&mut state, &mut step, raw_line, "```yaml");
        return (sl, state, step);
    }
    if state.in_frontmatter && matches!(raw_line.trim_end(), "---" | "...") {
        state.in_frontmatter = false;
        let sl = code_fence_line(&mut state, &mut step, raw_line, "```");
        return (sl, state, step);
    }

    // Code block fences.
    if trimmed.starts_with("```") && !state.in_frontmatter {
        let sl = code_fence_line(&mut state, &mut step, raw_line, trimmed);
        return (sl, state, step);
    }

    // Inside a code block. Fenced code is literal Markdown: in particular,
    // math delimiters in a `markdown` example must not start a math block.
    if let Some(code) = &mut state.code {
        let mut sl = StyledLine::new();
        sl.is_code_block = true;
        sl.code_block_lang = code.lang.clone();
        sl.spans = highlight_code_spans(raw_line, code);
        step.continues = true;
        step.presentation = Presentation::Shown;
        return (sl, state, step);
    }

    // Math block fences. Keep this narrow so ordinary markdown/HTML is not
    // accidentally promoted to a math block.
    if state.math_end.is_some() && is_obvious_markdown_boundary(trimmed) {
        state.math_end = None;
        step.before += 1;
    }

    if let Some(sl) = math_line(&mut state, &mut step, raw_line, trimmed) {
        return (sl, state, step);
    }

    // Table row.
    if trimmed.starts_with('|') && trimmed.contains('|') {
        let sl = table_row(&mut state, &mut step, raw_line, trimmed);
        return (sl, state, step);
    }

    // A regular line: its own block, styled inline.
    step.before += 1;
    (highlight_line(raw_line), state, step)
}

/// A ```` ``` ```` fence: opens a code block (recording its language) or
/// closes the open one.
fn code_fence_line(
    state: &mut LineState,
    step: &mut BlockStep,
    raw_line: &str,
    trimmed: &str,
) -> StyledLine {
    let mut sl = StyledLine::new();
    sl.is_code_block = true;
    sl.is_block_fence = true;
    step.continues = true;
    step.presentation = Presentation::Concealed;
    let font_size = if state.code.is_some() {
        state.code = None;
        step.after = 1;
        13.0
    } else {
        let lang = trimmed
            .strip_prefix("```")
            .filter(|rest| !rest.is_empty())
            .map(|rest| rest.trim().to_string());
        step.before = 1;
        step.opens = true;
        sl.code_block_lang = lang.clone();
        state.code = Some(CodeState {
            syntax: start_code_syntax(lang.as_deref()),
            lang,
        });
        14.0
    };
    sl.spans.push(StyledSpan {
        text: raw_line.to_string(),
        display_text: Some(String::new()),
        color: crate::design::tokens().doc_syntax,
        is_syntax: true,
        font_size,
        is_code: true,
        ..StyledSpan::plain("")
    });
    sl
}

/// A line that belongs to display math: a closing fence, an opening fence
/// (or a complete single-line block), or a line inside an open block.
fn math_line(
    state: &mut LineState,
    step: &mut BlockStep,
    raw_line: &str,
    trimmed: &str,
) -> Option<StyledLine> {
    let math_fence = |sl: &mut StyledLine| {
        sl.is_math_block = true;
        sl.is_block_fence = true;
        sl.spans.push(StyledSpan {
            text: raw_line.to_string(),
            display_text: Some(String::new()),
            color: crate::design::tokens().doc_math,
            is_syntax: true,
            is_math: true,
            font_size: 16.0,
            ..StyledSpan::plain("")
        });
    };

    if state
        .math_end
        .as_ref()
        .is_some_and(|end| is_matching_math_end(trimmed, end))
    {
        let mut sl = StyledLine::new();
        math_fence(&mut sl);
        state.math_end = None;
        step.presentation = Presentation::Concealed;
        step.continues = true;
        step.after = 1;
        return Some(sl);
    }

    if state.math_end.is_none()
        && let Some(end) = math_block_end_for(trimmed)
    {
        step.before += 1;
        let mut sl = StyledLine::new();
        let single_line = single_line_display_math(trimmed).or_else(|| {
            matches!(&end, MathBlockEnd::Environment(env) if has_matching_end_on_line(trimmed, env))
                .then_some(trimmed)
        });
        if let Some(inline_math) = single_line {
            sl.is_math_block = true;
            sl.spans.push(StyledSpan {
                text: raw_line.to_string(),
                display_text: Some(inline_math.to_string()),
                color: crate::design::tokens().doc_math,
                italic: true,
                font_size: 16.0,
                is_math: true,
                ..StyledSpan::plain("")
            });
            return Some(sl);
        }
        math_fence(&mut sl);
        state.math_end = Some(end);
        step.presentation = Presentation::Concealed;
        step.opens = true;
        step.continues = true;
        return Some(sl);
    }

    // Inside a math block.
    if state.math_end.is_some() {
        let mut sl = StyledLine::new();
        sl.is_math_block = true;
        sl.spans.push(StyledSpan {
            text: raw_line.to_string(),
            display_text: None,
            color: crate::design::tokens().doc_math,
            italic: true,
            font_size: 16.0,
            is_math: true,
            ..StyledSpan::plain("")
        });
        step.presentation = Presentation::Shown;
        step.continues = true;
        return Some(sl);
    }
    None
}

/// A `|`-delimited table row; the separator row is concealed.
fn table_row(
    state: &mut LineState,
    step: &mut BlockStep,
    raw_line: &str,
    trimmed: &str,
) -> StyledLine {
    if !state.in_table {
        state.in_table = true;
        step.before += 1;
        step.opens = true;
    }
    step.continues = true;
    let mut sl = StyledLine::new();
    sl.is_table_row = true;

    let is_separator = trimmed
        .chars()
        .all(|c| c == '|' || c == '-' || c == ' ' || c == ':');
    if is_separator {
        step.presentation = Presentation::Concealed;
        sl.spans.push(StyledSpan::syntax(
            raw_line,
            crate::design::tokens().doc_syntax,
            16.0,
        ));
    } else {
        step.presentation = Presentation::Shown;
        let mut parts = trimmed.split('|').collect::<Vec<_>>();
        if parts.first() == Some(&"") {
            parts.remove(0);
        }
        if parts.last() == Some(&"") {
            parts.pop();
        }
        for part in parts {
            let mut cell_spans = Vec::new();
            parse_inline_spans(part.trim(), &mut cell_spans);
            sl.table_cells.push(cell_spans);
        }
        sl.spans.push(StyledSpan::plain(raw_line)); // Raw text for editing
    }
    sl
}

/// The highlighter as it was before it became incremental, kept as a
/// reference: the stateful implementation must produce identical lines.
#[cfg(test)]
mod reference;

#[cfg(test)]
mod tests;
