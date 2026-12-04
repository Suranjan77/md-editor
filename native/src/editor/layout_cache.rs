//! Per-line height cache keys, so a line is remeasured only when something that affects it changes.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use crate::editor::highlight::StyledLine;

#[derive(Debug, Clone, Copy, Default)]
pub struct LineHeightCache {
    pub hash: u64,
    pub is_editing: bool,
    pub active_col: Option<usize>,
    /// Whether the line carried its math block's height.
    pub math_head: bool,
    /// Height of the line's body alone. Margins that depend on neighbouring
    /// lines are never cached.
    pub height: f32,
    pub valid: bool,
}

/// Hash of everything about a line that its body height depends on. Block ids
/// are left out: they renumber when lines are inserted above, without
/// changing anything a line's own height depends on.
pub fn line_hash(line: &StyledLine) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    line.is_code_block.hash(&mut hasher);
    line.is_math_block.hash(&mut hasher);
    line.code_block_lang.hash(&mut hasher);
    line.is_blockquote.hash(&mut hasher);
    line.callout.hash(&mut hasher);
    line.is_block_fence.hash(&mut hasher);
    line.is_table_row.hash(&mut hasher);
    for span in &line.spans {
        hash_span(span, &mut hasher);
    }
    for cell in &line.table_cells {
        for span in cell {
            hash_span(span, &mut hasher);
        }
    }
    hasher.finish()
}

pub fn resource_hash(
    line: &StyledLine,
    image_cache: &HashMap<String, (iced::widget::image::Handle, f32, f32)>,
    math_cache: &HashMap<String, crate::editor::renderer::MathRender>,
    drifted_crops: &HashSet<String>,
) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for span in &line.spans {
        if let Some(path) = span.image_path.as_deref() {
            path.hash(&mut hasher);
            image_cache
                .get(path)
                .map(|(_, w, h)| (w.to_bits(), h.to_bits()))
                .hash(&mut hasher);
            drifted_crops.contains(path).hash(&mut hasher);
        }
        if span.is_math || line.is_math_block {
            let tex = span.visible_text(false).trim_matches('$').trim();
            tex.hash(&mut hasher);
            math_cache
                .get(tex)
                .map(|m| {
                    (
                        m.has_inline,
                        m.has_block,
                        m.width.to_bits(),
                        m.height.to_bits(),
                        m.block_width.to_bits(),
                        m.block_height.to_bits(),
                    )
                })
                .hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn hash_span(span: &crate::editor::highlight::StyledSpan, hasher: &mut impl Hasher) {
    span.text.hash(hasher);
    span.display_text.hash(hasher);
    span.bold.hash(hasher);
    span.italic.hash(hasher);
    span.strikethrough.hash(hasher);
    span.font_size.to_bits().hash(hasher);
    span.is_code.hash(hasher);
    span.is_link.hash(hasher);
    span.link_target.hash(hasher);
    span.is_heading.hash(hasher);
    span.heading_level.hash(hasher);
    span.is_checkbox.hash(hasher);
    span.is_checked.hash(hasher);
    span.is_list_marker.hash(hasher);
    span.is_rule.hash(hasher);
    span.is_image.hash(hasher);
    span.image_path.hash(hasher);
    span.image_alt.hash(hasher);
    span.is_math.hash(hasher);
    span.is_syntax.hash(hasher);
    span.id.hash(hasher);
}
