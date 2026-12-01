//! Single-parse RGBA LaTeX rasterization for inline (`$...$`) and display (`$$...$$`) math.

use iced::widget::image::Handle;
use ratex_layout::{LayoutOptions, layout, to_display_list};
use ratex_parser::parser::parse;
use ratex_render::{RenderOptions, render_to_png};
use ratex_types::color::Color as RatexColor;
use ratex_types::math_style::MathStyle;

use crate::editor::renderer::{MATH_BLOCK_SCALE, MathRender};

/// Which style(s) of a TeX formula need to be rasterized.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct MathStyleRequest {
    pub inline: bool,
    pub block: bool,
}

fn placeholder_handle() -> Handle {
    Handle::from_rgba(1, 1, vec![0; 4])
}

/// Parse `tex` once and rasterize only the requested style(s) (`inline` and/or
/// `block`) directly to RGBA [`Handle`]s.
pub(crate) fn render_latex_styles(
    tex: &str,
    scale_factor: f32,
    ink: iced::Color,
    req: MathStyleRequest,
) -> Result<MathRender, String> {
    let ast = parse(tex).map_err(|e| format!("Parse error: {e}"))?;
    let rasterize =
        |device_pixel_ratio: f32, style: MathStyle| -> Result<(Handle, f32, f32), String> {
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

            let lbox = layout(&ast, &layout_opts);
            let display_list = to_display_list(&lbox);
            let bytes = render_to_png(&display_list, &options)
                .map_err(|e| format!("Render error: {e:?}"))?;

            let img = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
            let rgba = img.into_rgba8();
            let (w, h) = rgba.dimensions();
            // Logical size = bitmap pixels / raster DPR; layout works in logical
            // units, so this is DPR-invariant.
            Ok((
                Handle::from_rgba(w, h, rgba.into_raw()),
                w as f32 / device_pixel_ratio,
                h as f32 / device_pixel_ratio,
            ))
        };

    let scale = scale_factor.clamp(1.0, 6.0);

    // Rasterize inline math at 1.0× logical size and block math at
    // MATH_BLOCK_SCALE× so each draws 1:1 on the device-pixel grid.
    let (inline_handle, width, height) = if req.inline {
        rasterize(scale, MathStyle::Text)?
    } else {
        (placeholder_handle(), 0.0, 0.0)
    };

    let (block_handle, block_width, block_height) = if req.block {
        let (handle, block_w, block_h) =
            rasterize((MATH_BLOCK_SCALE * scale).min(6.0), MathStyle::Display)?;
        (
            handle,
            block_w * MATH_BLOCK_SCALE,
            block_h * MATH_BLOCK_SCALE,
        )
    } else {
        (placeholder_handle(), 0.0, 0.0)
    };

    Ok(MathRender {
        inline_handle,
        block_handle,
        width,
        height,
        block_width,
        block_height,
        has_inline: req.inline,
        has_block: req.block,
    })
}

/// Parse `tex` once and rasterize both inline and block styles.
#[cfg(test)]
pub(crate) fn render_latex_task(
    tex: &str,
    scale_factor: f32,
    ink: iced::Color,
) -> Result<MathRender, String> {
    render_latex_styles(
        tex,
        scale_factor,
        ink,
        MathStyleRequest {
            inline: true,
            block: true,
        },
    )
}
