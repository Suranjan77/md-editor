//! Dual-mode figure and image backdrop layers placed beneath ink strokes.
//!
//! Backdrops export as self-contained `<image>` elements inside
//! `<g id="ink-backdrops">` (using `data:image/png;base64,…` or a relative image
//! `href`) so external SVG viewers render them faithfully, while lossless
//! source metadata (`pdf://` URI, crop, transform) travels in
//! `<metadata id="md-editor-ink">`.

use serde::{Deserialize, Serialize};

use super::stroke::Vec2;

/// One movable, scalable image or PDF-crop backdrop layer beneath ink strokes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InkBackdrop {
    pub id: String,
    /// Top-left corner in page coordinates.
    pub x: f32,
    pub y: f32,
    /// Displayed size in page coordinates.
    pub width: f32,
    pub height: f32,
    /// External-viewer image reference (`data:image/png;base64,…` or relative vault path).
    pub href: String,
    /// Lossless origin URI (e.g. `pdf://papers/a.pdf?page=2&crop=10,20,100,50`) for jump-to-source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_uri: Option<String>,
}

impl InkBackdrop {
    /// Build a self-contained backdrop from raw PNG bytes (embedded as a data URI).
    pub fn from_png_bytes(
        png_bytes: &[u8],
        origin: Vec2,
        width: f32,
        height: f32,
        source_uri: Option<String>,
    ) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            x: origin.x,
            y: origin.y,
            width: width.max(1.0),
            height: height.max(1.0),
            href: format!("data:image/png;base64,{}", base64_encode(png_bytes)),
            source_uri,
        }
    }

    /// Decode an embedded `data:image/...;base64,…` backdrop to straight RGBA pixels.
    pub fn decode_rgba(&self) -> Option<(Vec<u8>, u32, u32)> {
        let (_, b64) = self.href.split_once(";base64,")?;
        if !self.href.starts_with("data:image/") {
            return None;
        }
        let bytes = base64_decode(b64)?;
        let img = image::load_from_memory(&bytes).ok()?.into_rgba8();
        let (w, h) = img.dimensions();
        Some((img.into_raw(), w, h))
    }

    pub fn bounds(&self) -> (Vec2, Vec2) {
        (
            Vec2::new(self.x, self.y),
            Vec2::new(self.x + self.width, self.y + self.height),
        )
    }

    #[cfg(test)]
    pub fn contains(&self, point: Vec2) -> bool {
        point.x >= self.x
            && point.x <= self.x + self.width
            && point.y >= self.y
            && point.y <= self.y + self.height
    }

    #[cfg(test)]
    pub fn translate(&mut self, delta: Vec2) {
        self.x += delta.x;
        self.y += delta.y;
    }

    #[cfg(test)]
    pub fn scale_uniform(&mut self, factor: f32) {
        let f = factor.clamp(0.1, 10.0);
        self.width = (self.width * f).max(16.0);
        self.height = (self.height * f).max(16.0);
    }
}

/// Standard RFC 4648 base64 encoder (no external crate needed).
pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    let (chunks, rem) = bytes.as_chunks::<3>();
    for &[a, b, c] in chunks {
        let n = ((a as u32) << 16) | ((b as u32) << 8) | (c as u32);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push(TABLE[(n & 63) as usize] as char);
    }
    match rem {
        [a] => {
            let n = (u32::from(*a)) << 16;
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            out.push('=');
            out.push('=');
        }
        [a, b] => {
            let n = (u32::from(*a) << 16) | (u32::from(*b) << 8);
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

/// Standard RFC 4648 base64 decoder (ignores ASCII whitespace).
pub(crate) fn base64_decode(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.as_chunks::<4>().0 {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Some(out)
}

/// Encode a decoded RGBA image as PNG bytes for embedding in `<g id="ink-backdrops">`.
pub fn rgba_to_png_bytes(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    let img = image::RgbaImage::from_raw(width, height, rgba.to_vec())
        .ok_or_else(|| "Invalid RGBA buffer dimensions".to_string())?;
    let mut buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut buf, image::ImageFormat::Png)
        .map_err(|e| format!("Failed to encode backdrop PNG: {e}"))?;
    Ok(buf.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn backdrop_round_trips_and_transforms() {
        let mut bd = InkBackdrop::from_png_bytes(
            b"\x89PNGtest",
            Vec2::new(10.0, 20.0),
            200.0,
            100.0,
            Some("pdf://papers/a.pdf?page=2&crop=10,20,200,100".into()),
        );
        assert!(bd.href.starts_with("data:image/png;base64,"));
        assert!(bd.contains(Vec2::new(50.0, 50.0)));
        assert!(!bd.contains(Vec2::new(5.0, 5.0)));
        bd.translate(Vec2::new(15.0, -5.0));
        assert_eq!((bd.x, bd.y), (25.0, 15.0));
        bd.scale_uniform(1.5);
        assert_eq!((bd.width, bd.height), (300.0, 150.0));
    }
}
