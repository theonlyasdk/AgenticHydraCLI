use std::io::Cursor;
use std::path::Path;

use base64::Engine as _;
use image::{ImageBuffer, ImageFormat, Rgba};

use crate::agent::message::ImageAttachment;

/// Reads an image from the system clipboard (if present), PNG-encodes it, and returns an attachment.
pub fn try_read_clipboard_image(id: usize) -> Option<ImageAttachment> {
    let mut clipboard = arboard::Clipboard::new().ok()?;
    let img = clipboard.get_image().ok()?;
    let width = img.width as u32;
    let height = img.height as u32;
    if width == 0 || height == 0 {
        return None;
    }

    let buffer: ImageBuffer<Rgba<u8>, Vec<u8>> =
        ImageBuffer::from_raw(width, height, img.bytes.into_owned())?;
    let mut png_bytes = Vec::new();
    buffer
        .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
        .ok()?;

    let b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
    Some(ImageAttachment {
        id,
        label: format!("[Image {id}]"),
        source_desc: "clipboard".to_string(),
        mime_type: "image/png".to_string(),
        bytes_len: png_bytes.len(),
        width,
        height,
        base64_data: b64,
    })
}

/// Loads an image file from disk (when user pastes/drags an image path into the composer).
pub fn try_load_image_file(raw_path: &str, id: usize) -> Option<ImageAttachment> {
    let trimmed = raw_path
        .trim()
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| raw_path.trim().strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or_else(|| raw_path.trim());

    let path = Path::new(trimmed);
    if !path.is_file() {
        return None;
    }
    let ext = path.extension()?.to_str()?.to_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => return None,
    };

    let bytes = std::fs::read(path).ok()?;
    if bytes.is_empty() || bytes.len() > 20 * 1024 * 1024 {
        return None;
    }

    let (width, height) = image::image_from_reader_dims(&bytes);
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let fname = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());

    Some(ImageAttachment {
        id,
        label: format!("[Image {id}]"),
        source_desc: fname,
        mime_type: mime.to_string(),
        bytes_len: bytes.len(),
        width,
        height,
        base64_data: b64,
    })
}

mod image {
    pub use ::image::*;

    pub fn image_from_reader_dims(bytes: &[u8]) -> (u32, u32) {
        if let Ok(reader) = ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format() {
            if let Ok(dims) = reader.into_dimensions() {
                return dims;
            }
        }
        (0, 0)
    }
}

pub fn format_bytes(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", (bytes as f64 / 1024.0).round() as usize)
    } else {
        format!("{bytes} B")
    }
}

/// Writes UTF-8 text to the system clipboard.
pub fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| format!("Clipboard unavailable: {e}"))?;
    clipboard
        .set_text(text.to_string())
        .map_err(|e| format!("Clipboard write failed: {e}"))
}

/// Extracts fenced markdown code blocks from assistant text in order.
pub fn extract_code_blocks(markdown: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut in_fence = false;
    let mut current = Vec::new();

    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            if in_fence {
                blocks.push(current.join("\n"));
                current.clear();
                in_fence = false;
            } else {
                in_fence = true;
            }
            continue;
        }
        if in_fence {
            current.push(line);
        }
    }
    if in_fence && !current.is_empty() {
        blocks.push(current.join("\n"));
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_fenced_code_blocks() {
        let md = "Intro\n```rust\nfn main() {}\n```\nMiddle\n```\necho hi\n```\n";
        let blocks = extract_code_blocks(md);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0], "fn main() {}");
        assert_eq!(blocks[1], "echo hi");
    }
}
