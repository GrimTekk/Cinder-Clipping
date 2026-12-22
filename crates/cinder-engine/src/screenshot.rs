//! Saving screenshots and putting them on the clipboard.

use crate::media::RawVideoFrame;
use cinder_core::config::ImageFormat;
use std::path::Path;

fn to_rgba(frame: &RawVideoFrame, peak_nits: f32) -> image::RgbaImage {
    // Screenshots are SDR images: 10-bit and HDR screens are converted.
    let frame = crate::media::color::to_bgrx8(frame, peak_nits);
    let mut img = image::RgbaImage::new(frame.width, frame.height);
    for y in 0..frame.height as usize {
        let row = &frame.data[y * frame.stride..y * frame.stride + frame.width as usize * 4];
        for (x, px) in row.chunks_exact(4).enumerate() {
            img.put_pixel(x as u32, y as u32, image::Rgba([px[2], px[1], px[0], 255]));
        }
    }
    img
}

/// Save `frame` to `path`; returns the RGBA image for the clipboard.
pub fn save(frame: &RawVideoFrame, path: &Path, format: ImageFormat, peak_nits: f32) -> Result<image::RgbaImage, String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let img = to_rgba(frame, peak_nits);
    let result = match format {
        ImageFormat::Png => img.save_with_format(path, image::ImageFormat::Png),
        ImageFormat::Webp => img.save_with_format(path, image::ImageFormat::WebP),
        ImageFormat::Jpg => image::DynamicImage::ImageRgba8(img.clone()).to_rgb8().save_with_format(path, image::ImageFormat::Jpeg),
    };
    result.map_err(|e| e.to_string())?;
    Ok(img)
}

/// Put a file on the clipboard as a file (a `text/uri-list`), so it can be
/// pasted into Discord or a file manager. Served from a background thread,
/// as on Wayland the owner keeps the clipboard alive. Blocks for a moment to
/// learn whether it worked.
pub fn copy_file_to_clipboard(path: &std::path::Path) -> bool {
    copy_files_to_clipboard(vec![path.to_path_buf()])
}

/// [`copy_file_to_clipboard`] for several at once.
pub fn copy_files_to_clipboard(paths: Vec<std::path::PathBuf>) -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let ok = (|| -> Result<(), arboard::Error> {
            let mut cb = arboard::Clipboard::new()?;
            #[cfg(target_os = "linux")]
            {
                use arboard::SetExtLinux;
                let _ = tx.send(true);
                // Returns only once something else is copied, or on failure.
                cb.set().wait().file_list(&paths)?;
            }
            #[cfg(not(target_os = "linux"))]
            {
                cb.set().file_list(&paths)?;
                let _ = tx.send(true);
            }
            Ok(())
        })();
        if let Err(e) = ok {
            tracing::warn!("clipboard: {e}");
            let _ = tx.send(false);
        }
    });
    // The clipboard opened; a refusal to take the file follows right away.
    rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap_or(false) && rx.recv_timeout(std::time::Duration::from_millis(200)).unwrap_or(true)
}

/// Put an image on the clipboard. On Wayland the clipboard is served by the
/// owning process, so a background thread keeps it available until another
/// app copies something.
pub fn copy_png_to_clipboard(img: &image::RgbaImage) -> bool {
    let data = arboard::ImageData {
        width: img.width() as usize,
        height: img.height() as usize,
        bytes: std::borrow::Cow::Owned(img.as_raw().clone()),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let ok = (|| -> Result<(), arboard::Error> {
            let mut cb = arboard::Clipboard::new()?;
            #[cfg(target_os = "linux")]
            {
                use arboard::SetExtLinux;
                let _ = tx.send(true);
                cb.set().wait().image(data)?;
            }
            #[cfg(not(target_os = "linux"))]
            {
                cb.set_image(data)?;
                let _ = tx.send(true);
            }
            Ok(())
        })();
        if let Err(e) = ok {
            tracing::warn!("clipboard: {e}");
            let _ = tx.send(false);
        }
    });
    rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_all_formats() {
        let frame = RawVideoFrame::bgrx(4, 2, 16, vec![200; 32].into(), 0);
        let dir = std::env::temp_dir().join(format!("cinder-shot-{}", std::process::id()));
        for (fmt, ext) in [(ImageFormat::Png, "png"), (ImageFormat::Webp, "webp"), (ImageFormat::Jpg, "jpg")] {
            let p = dir.join(format!("s.{ext}"));
            save(&frame, &p, fmt, 1000.0).unwrap();
            assert!(std::fs::metadata(&p).unwrap().len() > 0);
        }
        std::fs::remove_dir_all(dir).ok();
    }
}
