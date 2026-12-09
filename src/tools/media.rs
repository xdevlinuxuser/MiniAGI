//! Image loading for vision models.

use base64::Engine;
use std::fs;
use std::path::Path;

use crate::session::ImageAttachment;

/// Keep a single attachment small enough to survive many providers' request
/// limits. Larger images should be downscaled by the user first.
pub const MAX_IMAGE_BYTES: u64 = 12 * 1024 * 1024;

/// Map a file extension to an image MIME type that vision APIs accept.
pub fn mime_from_path(path: &Path) -> Option<&'static str> {
    let ext = path
        .extension()
        .and_then(|value| value.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "bmp" => Some("image/bmp"),
        _ => None,
    }
}

fn mime_from_magic(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"BM") {
        Some("image/bmp")
    } else {
        None
    }
}

/// Whether this path looks like an image we can send to a model.
pub fn is_image_path(path: &Path) -> bool {
    mime_from_path(path).is_some()
}

/// Load an image file into a base64 attachment, validating the format and size.
pub fn load_image(path: &Path) -> Result<ImageAttachment, String> {
    let metadata = fs::metadata(path).map_err(|error| format!("cannot stat image: {error}"))?;
    if metadata.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "image is too large ({} bytes, limit {MAX_IMAGE_BYTES}); downscale it first",
            metadata.len()
        ));
    }
    let bytes = fs::read(path).map_err(|error| format!("cannot read image: {error}"))?;
    if bytes.is_empty() {
        return Err("image file is empty".to_string());
    }
    let mime = mime_from_magic(&bytes)
        .or_else(|| mime_from_path(path))
        .ok_or_else(|| "unsupported image format (use PNG, JPEG, WEBP, GIF, or BMP)".to_string())?;
    Ok(ImageAttachment::new(
        mime,
        base64::engine::general_purpose::STANDARD.encode(&bytes),
        path.display().to_string(),
    ))
}

/// Load raw screenshot bytes captured to a temporary file.
pub fn load_image_bytes(bytes: Vec<u8>, path: &Path) -> Result<ImageAttachment, String> {
    if bytes.is_empty() {
        return Err("capture produced an empty image".to_string());
    }
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err(format!(
            "capture is too large ({} bytes, limit {MAX_IMAGE_BYTES})",
            bytes.len()
        ));
    }
    let mime = mime_from_magic(&bytes).unwrap_or("image/png");
    Ok(ImageAttachment::new(
        mime,
        base64::engine::general_purpose::STANDARD.encode(&bytes),
        path.display().to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    const PIXEL_PNG: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Y9ZlS8AAAAASUVORK5CYII=";

    #[test]
    fn detects_and_loads_png() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pixel.png");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(PIXEL_PNG)
            .unwrap();
        std::fs::write(&path, &bytes).unwrap();

        assert!(is_image_path(&path));
        let image = load_image(&path).unwrap();
        assert_eq!(image.mime, "image/png");
        assert_eq!(image.path, path.display().to_string());
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(image.data)
                .unwrap(),
            bytes
        );
    }

    #[test]
    fn ignores_non_image_extensions() {
        assert!(!is_image_path(Path::new("notes.txt")));
        assert!(!is_image_path(Path::new("archive.tar.gz")));
    }
}
