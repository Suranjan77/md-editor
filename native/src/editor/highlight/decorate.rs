//! Document-level decoration passes over highlighted lines: block ids, merged
//! display math, and sequential caption numbers.

use super::{LineSource, Presentation, StyledLine, math_env};

/// Document-level pass over the highlighted lines: block ids, consolidated
/// display math, and caption numbers. Idempotent, so it can run after every
/// update over lines it has already decorated.
pub(super) fn decorate(lines: &mut [StyledLine], sources: &[LineSource]) {
    number_blocks(lines, sources);
    merge_math_blocks(lines, sources);
    number_captions(lines);
}

/// Assign block ids: consecutive lines of one code block, math block or
/// table share an id, and every other line has its own.
///
/// Every block is homogeneous — all its lines are of one kind — so consumers
/// can take a block's kind from any of its lines. Malformed nesting (a `$$`
/// inside a code fence, say) can make a line continue a block of another
/// kind; such a line starts a block of its own instead.
fn number_blocks(lines: &mut [StyledLine], sources: &[LineSource]) {
    let (mut next, mut open) = (0usize, 0usize);
    let mut open_kind = None;
    for (line, source) in lines.iter_mut().zip(sources) {
        let step = source.step;
        let kind = block_kind(line);
        next += step.before as usize;
        if step.opens {
            open = next;
            open_kind = kind;
        } else if step.continues && kind != open_kind {
            next += 1;
            open = next;
            open_kind = kind;
        }
        line.block_id = if step.continues { open } else { next };
        next += step.after as usize;
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum BlockKind {
    Code,
    Math,
    Table,
}

pub(super) fn block_kind(line: &StyledLine) -> Option<BlockKind> {
    if line.is_code_block {
        Some(BlockKind::Code)
    } else if line.is_math_block {
        Some(BlockKind::Math)
    } else if line.is_table_row {
        Some(BlockKind::Table)
    } else {
        None
    }
}

/// Collect each fenced math block's source onto its opening fence, which
/// renders the equation, and conceal the lines after it.
fn merge_math_blocks(lines: &mut [StyledLine], sources: &[LineSource]) {
    // Start from each line's own presentation, so a line that has left a
    // math block since the last pass doesn't keep that block's concealment.
    for (line, source) in lines.iter_mut().zip(sources) {
        let (display, is_syntax) = match source.step.presentation {
            Presentation::Own => continue,
            Presentation::Shown => (None, false),
            Presentation::Concealed => (Some(String::new()), true),
        };
        for span in &mut line.spans {
            span.display_text = display.clone();
            span.is_syntax = is_syntax;
        }
    }

    let mut idx = 0;
    while idx < lines.len() {
        if !(lines[idx].is_math_block && lines[idx].is_block_fence && lines[idx].block_id > 0) {
            idx += 1;
            continue;
        }
        let block_id = lines[idx].block_id;
        let mut math_lines: Vec<String> = Vec::new();

        // If the opening fence has some math content (like \begin{align}), include it.
        let first_trimmed = lines[idx]
            .spans
            .first()
            .map(|s| s.text.trim())
            .unwrap_or("");
        if math_env(first_trimmed, "\\begin").is_some() {
            math_lines.push(first_trimmed.to_string());
        }

        let mut j = idx + 1;
        while j < lines.len() && lines[j].block_id == block_id {
            let first = lines[j].spans.first().map(|s| s.text.as_str());
            if !lines[j].is_block_fence {
                if let Some(text) = first {
                    math_lines.push(text.to_string());
                }
            } else if let Some(text) = first.map(str::trim)
                && math_env(text, "\\end").is_some()
            {
                // If the closing fence is \end{...}, include it.
                math_lines.push(text.to_string());
            }
            j += 1;
        }

        let consolidated = math_lines.join("\n");
        if let Some(span) = lines[idx].spans.first_mut()
            && !consolidated.is_empty()
        {
            span.display_text = Some(consolidated);
            span.is_syntax = false;
            span.is_math = true;
            span.font_size = 16.0;
        }

        for hidden in &mut lines[idx + 1..j] {
            for span in &mut hidden.spans {
                span.display_text = Some(String::new());
                span.is_syntax = true;
            }
        }

        idx = j;
    }
}

/// Assign sequential ids to images, display math blocks, tables and code
/// blocks, for numbered captions and cross-reference links.
fn number_captions(lines: &mut [StyledLine]) {
    let (mut images, mut equations, mut tables, mut code) = (0, 0, 0, 0);
    let mut seen_math = std::collections::HashSet::new();
    let mut seen_tables = std::collections::HashSet::new();
    let mut seen_code = std::collections::HashSet::new();

    for line in lines.iter_mut() {
        if let Some(first) = line.spans.first_mut()
            && !first.is_image
        {
            first.id = None;
        }
        if line.is_math_block && line.block_id > 0 && seen_math.insert(line.block_id) {
            equations += 1;
            if let Some(first) = line.spans.first_mut() {
                first.id = Some(format!("equation-{}", equations));
            }
        }
        if line.is_table_row && line.block_id > 0 && seen_tables.insert(line.block_id) {
            tables += 1;
            if let Some(first) = line.spans.first_mut() {
                first.id = Some(format!("table-{}", tables));
            }
        }
        if line.is_code_block && line.block_id > 0 && seen_code.insert(line.block_id) {
            code += 1;
            if let Some(first) = line.spans.first_mut() {
                first.id = Some(format!("code-{}", code));
            }
        }
        for span in &mut line.spans {
            if span.is_image {
                images += 1;
                span.id = Some(format!("figure-{}", images));
            }
        }
    }
}
