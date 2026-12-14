//! Server-side image thumbnails: `GET .../files/{id}?thumb=<px>` returns the image scaled so its
//! longest edge is `px` (clamped to 16..=1024), re-encoded as JPEG. Pure Rust (the `image`
//! crate), no external service. Only JPEG, PNG and WebP sources; the upload limit already caps
//! the input size and `decode_limits` caps the decoded size, so a decompression bomb is refused.

use std::io::Cursor;

use image::{ImageReader, Limits, codecs::jpeg::JpegEncoder, imageops::FilterType};

pub const MIN_EDGE: u32 = 16;
pub const MAX_EDGE: u32 = 1024;

/// Parse the `thumb` query value: a pixel count, clamped. `None` when it is not a number.
pub fn edge_from(value: &str) -> Option<u32> {
    value
        .trim()
        .parse::<u32>()
        .ok()
        .map(|n| n.clamp(MIN_EDGE, MAX_EDGE))
}

/// Source types a thumbnail can be made from.
pub fn thumbable(content_type: &str) -> bool {
    matches!(
        content_type
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "image/jpeg" | "image/png" | "image/webp"
    )
}

fn decode_limits() -> Limits {
    let mut l = Limits::default();
    l.max_image_width = Some(12_000);
    l.max_image_height = Some(12_000);
    l.max_alloc = Some(256 * 1024 * 1024);
    l
}

/// Scale `bytes` so the longest edge is at most `edge` (never enlarged) and encode as JPEG.
pub fn make(bytes: &[u8], edge: u32) -> Result<Vec<u8>, String> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    reader.limits(decode_limits());
    let img = reader.decode().map_err(|e| e.to_string())?;
    let img = if img.width().max(img.height()) > edge {
        img.resize(edge, edge, FilterType::Triangle)
    } else {
        img
    };
    // JPEG has no alpha: flatten onto RGB
    let rgb = img.to_rgb8();
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, 80)
        .encode_image(&rgb)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, RgbImage};

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        RgbImage::new(w, h)
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn edge_is_clamped() {
        assert_eq!(edge_from("200"), Some(200));
        assert_eq!(edge_from("1"), Some(MIN_EDGE));
        assert_eq!(edge_from("99999"), Some(MAX_EDGE));
        assert_eq!(edge_from("abc"), None);
        assert_eq!(edge_from("-5"), None);
    }

    #[test]
    fn only_raster_types() {
        assert!(thumbable("image/jpeg"));
        assert!(thumbable("IMAGE/PNG; charset=x"));
        assert!(!thumbable("image/svg+xml"));
        assert!(!thumbable("application/pdf"));
    }

    #[test]
    fn scales_down_keeps_aspect_and_never_enlarges() {
        let out = make(&png(800, 400), 100).unwrap();
        let img = image::load_from_memory(&out).unwrap();
        assert_eq!((img.width(), img.height()), (100, 50));
        let small = make(&png(40, 20), 100).unwrap();
        let img = image::load_from_memory(&small).unwrap();
        assert_eq!((img.width(), img.height()), (40, 20));
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(make(b"not an image", 100).is_err());
    }
}
