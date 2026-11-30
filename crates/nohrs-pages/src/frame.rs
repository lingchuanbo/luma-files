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

/// Whether `path`'s frame can be decoded by the `image` crate; everything else
/// is a video (or a foreign format) and, when it plays, gets a timeline.
pub fn is_picture(path: &str) -> bool {
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_lowercase())
        .unwrap_or_default();
    PICTURES.contains(&extension.as_str())
}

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

/// A video's length in milliseconds, read from its container.
pub fn video_duration_ms(path: &str) -> Result<u64, String> {
    #[cfg(windows)]
    {
        video::duration_ms(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err("视频预览只在 Windows 上提供".to_string())
    }
}

/// The video frame at `position_ms`, fitted into `max_edge`, as BGRA pixels in
/// the layout `RenderImage` keeps.
pub fn render_video_frame(
    path: &str,
    position_ms: u64,
    max_edge: u32,
) -> Result<(u32, u32, Vec<u8>), String> {
    #[cfg(windows)]
    {
        video::frame(path, position_ms, max_edge)
    }
    #[cfg(not(windows))]
    {
        let _ = (path, position_ms, max_edge);
        Err("视频预览只在 Windows 上提供".to_string())
    }
}

/// Media Foundation, confined to this module: seeking a frame in a video needs
/// a real decoder, which the Shell thumbnail cannot give (it answers one
/// poster frame and nothing else).
#[cfg(windows)]
#[allow(unsafe_code)]
mod video {
    use std::sync::OnceLock;

    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    use windows::core::{GUID, HSTRING};

    /// Media Foundation for the life of this process (a one-shot worker).
    fn init() {
        static ONCE: OnceLock<()> = OnceLock::new();
        ONCE.get_or_init(|| unsafe {
            if let Err(error) = CoInitializeEx(None, COINIT_MULTITHREADED).ok() {
                eprintln!("COM for the video worker: {error}");
            }
            if let Err(error) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
                eprintln!("Media Foundation for the video worker: {error}");
            }
        });
    }

    pub fn duration_ms(path: &str) -> Result<u64, String> {
        init();
        unsafe {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), None)
                .map_err(|error| error.to_string())?;
            let value = reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                .map_err(|error| error.to_string())?;
            let ticks = u64::try_from(&value).map_err(|_| "无法读取视频时长".to_string())?;
            Ok(ticks / 10_000)
        }
    }

    pub fn frame(
        path: &str,
        position_ms: u64,
        max_edge: u32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        init();
        unsafe {
            // The source reader does not convert to RGB32 by itself; video
            // processing has to be asked for (it brings the converter).
            let mut attributes: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attributes, 1).map_err(|error| error.to_string())?;
            let attributes = attributes.ok_or_else(|| "无法创建解码属性".to_string())?;
            attributes
                .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
                .map_err(|error| error.to_string())?;
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), &attributes)
                .map_err(|error| error.to_string())?;
            let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            reader
                .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
                .map_err(|error| error.to_string())?;
            reader
                .SetStreamSelection(stream, true)
                .map_err(|error| error.to_string())?;
            let wanted = MFCreateMediaType().map_err(|error| error.to_string())?;
            wanted
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|error| error.to_string())?;
            wanted
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .map_err(|error| error.to_string())?;
            reader
                .SetCurrentMediaType(stream, None, &wanted)
                .map_err(|error| error.to_string())?;
            let format = reader
                .GetCurrentMediaType(stream)
                .map_err(|error| error.to_string())?;
            let packed = format.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
            let width = (packed >> 32) as u32;
            let height = (packed & 0xffff_ffff) as u32;
            if width == 0 || height == 0 {
                return Err("这个文件没有可解码的视频画面".to_string());
            }
            // 100-ns units, as the source reader counts time.
            let position = PROPVARIANT::from((position_ms as i64) * 10_000);
            reader
                .SetCurrentPosition(&GUID::zeroed(), &position)
                .map_err(|error| error.to_string())?;
            loop {
                let mut flags = 0u32;
                let mut sample: Option<IMFSample> = None;
                reader
                    .ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))
                    .map_err(|error| error.to_string())?;
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    return Err("视频已经到结尾".to_string());
                }
                let Some(sample) = sample else {
                    continue;
                };
                let Ok(buffer) = sample.ConvertToContiguousBuffer() else {
                    continue;
                };
                let (mut data, mut length) = (std::ptr::null_mut::<u8>(), 0u32);
                buffer
                    .Lock(&mut data, None, Some(&mut length))
                    .map_err(|error| error.to_string())?;
                if data.is_null() {
                    let _ = buffer.Unlock();
                    continue;
                }
                // MF_MT_DEFAULT_STRIDE says how the rows are ordered: a
                // negative stride is a bottom-up image, which has to be flipped;
                // a positive one is already top-down.
                let declared = format
                    .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                    .map(|value| value as i32)
                    .unwrap_or(width as i32 * 4);
                let stride = declared.unsigned_abs() as usize;
                if stride >= width as usize * 4 && length as usize >= stride * height as usize {
                    let bytes = std::slice::from_raw_parts(data, stride * height as usize);
                    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
                    let rows: Box<dyn Iterator<Item = usize>> = if declared < 0 {
                        Box::new((0..height as usize).rev())
                    } else {
                        Box::new(0..height as usize)
                    };
                    for row in rows {
                        let start = row * stride;
                        for pixel in bytes[start..start + width as usize * 4].as_chunks::<4>().0 {
                            pixels.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 0xFF]);
                        }
                    }
                    let _ = buffer.Unlock();
                    return fit(pixels, width, height, max_edge);
                }
                let _ = buffer.Unlock();
                return Err("这一帧的画面大小不对".to_string());
            }
        }
    }

    /// Fits the frame into `max_edge`; the bytes stay BGRA, the layout the
    /// protocol carries.
    fn fit(
        pixels: Vec<u8>,
        width: u32,
        height: u32,
        max_edge: u32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        let image = image::RgbaImage::from_raw(width, height, pixels)
            .ok_or_else(|| "帧大小不对".to_string())?;
        // `DynamicImage::thumbnail` keeps the aspect ratio, unlike
        // `imageops::thumbnail`, which would squash the picture square.
        let fitted = image::DynamicImage::ImageRgba8(image)
            .thumbnail(max_edge, max_edge)
            .into_rgba8();
        let (width, height) = fitted.dimensions();
        Ok((width, height, fitted.into_raw()))
    }
}

/// Runs the preview program with `arguments` and returns its stdout. The
/// program is beside this one; a missing build says so instead of pretending.
fn run_worker(arguments: &[&str]) -> Result<Vec<u8>, String> {
    let current = std::env::current_exe().map_err(|error| error.to_string())?;
    let Some(binary) = crate::preview_process::binary_beside_public(&current) else {
        return Err("找不到 LumaPreview 程序（它应与主程序在同一文件夹）".to_string());
    };
    let output = std::process::Command::new(binary)
        .args(arguments)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if message.is_empty() {
            "预览进程没有给出结果".to_string()
        } else {
            message
        });
    }
    Ok(output.stdout)
}

/// Runs the preview program for one frame and keeps the pixels.
pub fn request_frame(path: &str, max_edge: u32) -> Result<RenderImage, String> {
    let max_edge = max_edge.to_string();
    let stdout = run_worker(&["--frame", path, &max_edge])?;
    let (width, height, pixels) = decode_frame(&stdout)?;
    crate::explorer::thumbnails::render_image(width, height, pixels)
        .ok_or_else(|| "预览像素尺寸不对".to_string())
}

/// A video frame at `position_ms`, decoded by the preview process.
pub fn request_video_frame(
    path: &str,
    position_ms: u64,
    max_edge: u32,
) -> Result<RenderImage, String> {
    let position = position_ms.to_string();
    let max_edge = max_edge.to_string();
    let stdout = run_worker(&["--video-frame", path, &position, &max_edge])?;
    let (width, height, pixels) = decode_frame(&stdout)?;
    crate::explorer::thumbnails::render_image(width, height, pixels)
        .ok_or_else(|| "预览像素尺寸不对".to_string())
}

/// The video's length in milliseconds, from the preview process.
pub fn request_video_duration(path: &str) -> Result<u64, String> {
    let stdout = run_worker(&["--video-duration", path])?;
    String::from_utf8_lossy(&stdout)
        .trim()
        .parse()
        .map_err(|_| "无法读取视频时长".to_string())
}

/// Where a click on the timeline of `duration_ms` lands: `ratio` in `0..=1`.
pub fn position_at(ratio: f32, duration_ms: u64) -> u64 {
    let ratio = ratio.clamp(0.0, 1.0);
    ((ratio as f64 * duration_ms as f64).round() as u64).min(duration_ms)
}

/// `m:ss` (or `h:mm:ss` past an hour) for the timeline.
pub fn time_label(milliseconds: u64) -> String {
    let seconds = milliseconds / 1_000;
    let (hours, minutes, seconds) = (seconds / 3_600, (seconds / 60) % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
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

    #[test]
    fn timeline_positions_clamp_and_labels_read_like_a_player() {
        use super::{position_at, time_label};
        assert_eq!(position_at(0.5, 10_000), 5_000);
        assert_eq!(position_at(0.0, 10_000), 0);
        assert_eq!(position_at(2.0, 10_000), 10_000);
        assert_eq!(position_at(-1.0, 10_000), 0);
        assert_eq!(time_label(0), "0:00");
        assert_eq!(time_label(63_000), "1:03");
        assert_eq!(time_label(3_600_000), "1:00:00");
        assert_eq!(time_label(3_723_000), "1:02:03");
    }
}
