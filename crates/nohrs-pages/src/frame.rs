//! Frames for the embedded preview: decoded in the preview process, drawn in
//! this one.
//!
//! Win32 will not let another process's window paint over GPUI's DirectComposition
//! surface, so the host does not reparent the preview window. Instead the
//! preview process renders the first frame to pixels (its own decoder, its own
//! crash domain), sends them over stdout, and the explorer draws them with the
//! same `RenderImage` path its thumbnails use.

use gpui::RenderImage;

use crate::explorer::thumbnails::Mode;

/// Extensions decoded with the `image` crate; everything else asks the Shell
/// for its thumbnail (a video's poster frame, for one).
const PICTURES: [&str; 10] = [
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "tif", "tiff", "avif",
];

/// The first frame of `path`, fitted into `max_edge`, as BGRA pixels in the
/// layout `RenderImage` keeps.
#[allow(clippy::disallowed_methods)]
pub fn render_frame(path: &str, max_edge: u32) -> Result<(u32, u32, Vec<u8>), String> {
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_lowercase())
        .unwrap_or_default();
    if PICTURES.contains(&extension.as_str()) {
        let decoded = image::open(path)
            .map_err(|error| error.to_string())?
            .thumbnail(max_edge, max_edge)
            .into_rgba8();
        let (width, height) = decoded.dimensions();
        let mut pixels = decoded.into_raw();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            let alpha = u16::from(pixel[3]);
            let premultiply = |channel: u8| ((u16::from(channel) * alpha + 127) / 255) as u8;
            let (red, green, blue) = (pixel[0], pixel[1], pixel[2]);
            pixel[0] = premultiply(blue);
            pixel[1] = premultiply(green);
            pixel[2] = premultiply(red);
        }
        return Ok((width, height, pixels));
    }
    shell_frame(path, max_edge)
}

#[cfg(windows)]
fn shell_frame(path: &str, max_edge: u32) -> Result<(u32, u32, Vec<u8>), String> {
    crate::explorer::thumbnails::init_thread();
    crate::explorer::thumbnails::extract_pixels(path, max_edge, Mode::Generate)
        .ok_or_else(|| "系统没有给出这个文件的预览图".to_string())
}

#[cfg(not(windows))]
fn shell_frame(_path: &str, _max_edge: u32) -> Result<(u32, u32, Vec<u8>), String> {
    Err("这个格式的预览只在 Windows 上提供".to_string())
}

/// Runs the preview program for one frame and keeps the pixels.
pub fn request_frame(path: &str, max_edge: u32) -> Result<RenderImage, String> {
    let current = std::env::current_exe().map_err(|error| error.to_string())?;
    let Some(binary) = crate::preview_process::binary_beside_public(&current) else {
        return Err("找不到 LumaPreview 程序（它应与主程序在同一文件夹）".to_string());
    };
    let output = std::process::Command::new(binary)
        .arg("--frame")
        .arg(path)
        .arg(max_edge.to_string())
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let (width, height, pixels) = decode_frame(&output.stdout)?;
    crate::explorer::thumbnails::render_image(width, height, pixels)
        .ok_or_else(|| "预览像素尺寸不对".to_string())
}

/// The worker's reply: `width`, `height`, `len`, then BGRA bytes; all four
/// little-endian `u32`s except the last, which is a byte count.
pub(crate) fn decode_frame(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    const HEADER: usize = 12;
    if bytes.len() < HEADER {
        return Err("预览进程没有返回画面".to_string());
    }
    let width = u32::from_le_bytes(bytes[0..4].try_into().unwrap_or_default());
    let height = u32::from_le_bytes(bytes[4..8].try_into().unwrap_or_default());
    let length = u32::from_le_bytes(bytes[8..12].try_into().unwrap_or_default()) as usize;
    if width == 0 || height == 0 {
        return Err("预览进程返回了空画面".to_string());
    }
    let expected = length;
    if bytes.len() < HEADER + expected || expected != width as usize * height as usize * 4 {
        return Err("预览进程返回的画面大小不对".to_string());
    }
    Ok((width, height, bytes[HEADER..HEADER + expected].to_vec()))
}

#[cfg(test)]
mod tests {
    use super::decode_frame;

    #[test]
    fn a_frame_header_is_read_and_checked() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&8u32.to_le_bytes());
        bytes.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        let (width, height, pixels) = decode_frame(&bytes).expect("a frame");
        assert_eq!((width, height), (2, 1));
        assert_eq!(pixels.len(), 8);

        assert!(decode_frame(&bytes[..8]).is_err(), "short header");
        let mut mismatched = bytes.clone();
        mismatched[8..12].copy_from_slice(&4u32.to_le_bytes());
        assert!(decode_frame(&mismatched).is_err(), "wrong byte count");
    }
}
