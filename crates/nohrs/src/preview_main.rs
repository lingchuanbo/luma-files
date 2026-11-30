//! The out-of-process preview.
//!
//! Two jobs:
//! - `LumaPreview.exe <file>` opens a window of its own showing the file; the
//!   explorer starts this for "在新进程预览".
//! - `LumaPreview.exe --frame <file> <max-edge>` decodes the first frame and
//!   writes it to stdout for the embedded host ("内嵌预览（独立进程）"). It never
//!   opens a window then, so a codec that crashes takes only this process down.
//!
//! Both keep the explorer out of the decode: a picture or video frame is the
//! one thing here that can hang or crash in a third-party decoder.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::io::Write as _;
use std::path::{Path, PathBuf};

use gpui::{
    App, Application, Bounds, Context, ObjectFit, Render, SharedString, TitlebarOptions, Window,
    WindowAppearance, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div,
    img, prelude::*, px, rgb, size,
};
use nohrs_ui::assets::Assets;
use nohrs_ui::theme::theme;

/// Extensions the preview window draws itself. Anything else is handed to its
/// own program: this window is for looking, not for hosting a decoder per
/// format.
const PICTURES: [&str; 10] = [
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "tif", "tiff", "avif",
];

fn is_picture(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            PICTURES
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

/// What the window shows, read once from the file.
struct Preview {
    path: PathBuf,
    title: String,
    /// A picture the image loader can draw.
    picture: bool,
    /// `2.1 MB`, or `—` when the file cannot be read.
    size: String,
}

impl Preview {
    fn read(path: PathBuf) -> Self {
        let title = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let size = std::fs::metadata(&path)
            .map(|metadata| human_size(metadata.len()))
            .unwrap_or_else(|_| "—".to_string());
        Self {
            picture: is_picture(&path),
            path,
            title,
            size,
        }
    }
}

impl Render for Preview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let header = div()
            .h(px(44.0))
            .px(px(12.0))
            .flex()
            .items_center()
            .border_b_1()
            .border_color(rgb(theme::border()))
            .bg(rgb(theme::toolbar_bg()))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(theme::fg()))
                    .truncate()
                    .child(self.title.clone()),
            );
        let body = if self.picture {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .p(px(16.0))
                .child(
                    img(self.path.clone())
                        .max_w_full()
                        .max_h_full()
                        .object_fit(ObjectFit::Contain),
                )
                .into_any_element()
        } else {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .p(px(24.0))
                .child(
                    div()
                        .text_lg()
                        .text_color(rgb(theme::fg()))
                        .child(self.title.clone()),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(theme::muted()))
                        .child(self.size.clone()),
                )
                .child(div().text_sm().text_color(rgb(theme::muted())).child(
                    "此格式请用它自己的程序打开；这个窗口在独立进程里，出错不会带走主程序。",
                ))
                .into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::bg()))
            .child(header)
            .child(body)
    }
}

/// A byte count as a person reads it, in the units the listing uses.
fn human_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let bytes = bytes as f64;
    if bytes < KIB {
        return format!("{bytes:.0} B");
    }
    if bytes < KIB * 1024.0 {
        return format!("{:.1} KB", bytes / KIB);
    }
    if bytes < KIB * 1024.0 * 1024.0 {
        return format!("{:.1} MB", bytes / (KIB * 1024.0));
    }
    format!("{:.2} GB", bytes / (KIB * 1024.0 * 1024.0))
}

fn window_options(bounds: Bounds<gpui::Pixels>, title: String) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(SharedString::from(title)),
            appears_transparent: false,
            traffic_light_position: None,
        }),
        focus: true,
        show: true,
        kind: WindowKind::Normal,
        window_class: Some("LumaFilesPreview"),
        is_movable: true,
        is_resizable: true,
        is_minimizable: true,
        display_id: None,
        window_background: WindowBackgroundAppearance::Opaque,
        app_id: None,
        window_min_size: None,
        window_decorations: None,
        tabbing_identifier: None,
    }
}

/// `--frame` / `--video-frame`: decode one frame, write it to stdout as
/// `width`, `height`, `len` and BGRA bytes (all little-endian), then exit. No
/// window, no GPUI: this is the process the embedded preview trusts with the
/// decoder.
fn write_frame(frame: Result<(u32, u32, Vec<u8>), String>) -> std::process::ExitCode {
    match frame {
        Ok((width, height, pixels)) => {
            let mut out = std::io::stdout().lock();
            let write = out
                .write_all(&width.to_le_bytes())
                .and_then(|()| out.write_all(&height.to_le_bytes()))
                .and_then(|()| out.write_all(&(pixels.len() as u32).to_le_bytes()))
                .and_then(|()| out.write_all(&pixels))
                .and_then(|()| out.flush());
            match write {
                Ok(()) => std::process::ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("无法写出画面：{error}");
                    std::process::ExitCode::FAILURE
                }
            }
        }
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn parse_edge(value: Option<std::ffi::OsString>) -> u32 {
    value
        .and_then(|value| value.to_str().and_then(|value| value.parse().ok()))
        .unwrap_or(1600)
}

fn main() -> std::process::ExitCode {
    let mut arguments = std::env::args_os().skip(1);
    let first = arguments.next().unwrap_or_default();
    if first == "--frame" {
        let Some(path) = arguments.next() else {
            eprintln!("usage: LumaPreview --frame <file> [max-edge]");
            return std::process::ExitCode::FAILURE;
        };
        let edge = parse_edge(arguments.next());
        let path = PathBuf::from(path);
        return write_frame(nohrs_pages::frame::render_frame(
            &path.to_string_lossy(),
            edge,
        ));
    }
    if first == "--video-frame" {
        let (Some(path), Some(position)) = (arguments.next(), arguments.next()) else {
            eprintln!("usage: LumaPreview --video-frame <file> <milliseconds> [max-edge]");
            return std::process::ExitCode::FAILURE;
        };
        let edge = parse_edge(arguments.next());
        let position = position
            .to_str()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let path = PathBuf::from(path);
        return write_frame(nohrs_pages::frame::render_video_frame(
            &path.to_string_lossy(),
            position,
            edge,
        ));
    }
    if first == "--video-duration" {
        let Some(path) = arguments.next() else {
            eprintln!("usage: LumaPreview --video-duration <file>");
            return std::process::ExitCode::FAILURE;
        };
        let path = PathBuf::from(path);
        return match nohrs_pages::frame::video_duration_ms(&path.to_string_lossy()) {
            Ok(milliseconds) => {
                println!("{milliseconds}");
                std::process::ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("{error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    let path = PathBuf::from(first);
    let title = format!(
        "预览 - {}",
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    );
    Application::new()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            // Follow the system light/dark setting, as the explorer does when
            // `[theme] mode = "system"`.
            let dark = matches!(
                cx.window_appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            );
            nohrs_ui::theme::theme::set_dark(dark);
            let bounds = Bounds::centered(None, size(px(900.0), px(650.0)), cx);
            let options = window_options(bounds, title.clone());
            let preview = Preview::read(path.clone());
            cx.open_window(options, move |_window, cx| {
                cx.new(|_cx| Preview {
                    path: preview.path.clone(),
                    title: preview.title.clone(),
                    picture: preview.picture,
                    size: preview.size.clone(),
                })
            })
            .ok();
            cx.activate(true);
        });
    std::process::ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_picture_extensions_are_drawn_here() {
        assert!(is_picture(Path::new("C:\\a\\foto.JPG")));
        assert!(is_picture(Path::new("foto.png")));
        assert!(!is_picture(Path::new("video.mp4")));
        assert!(!is_picture(Path::new("sem-extensao")));
    }

    #[test]
    fn sizes_read_like_the_listing() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(human_size(3 * 1024 * 1024), "3.0 MB");
    }
}
