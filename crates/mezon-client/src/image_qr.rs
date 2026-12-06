mod detector;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;

pub const IMAGE_QR_FIELD: &str = "is_qr";
pub const IMAGE_QR_WAIT: Duration = Duration::from_secs(2);
pub const IMAGE_QR_LATE_WAIT: Duration = Duration::from_secs(30);

const IMAGE_QR_FLAG: &str = "true";
const MAX_DECODE_EDGE: u32 = 1600;
const MAX_FILE_BYTES: u64 = 25 * 1024 * 1024;
const SCAN_CONCURRENCY: usize = 2;

pub fn is_scan_candidate(filetype: &str, path: &Path) -> bool {
    let mime = filetype.to_ascii_lowercase();
    let is_gif = mime == "image/gif"
        || path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("gif"));
    mime.starts_with("image/") && !is_gif
}

pub fn with_image_qr_flag(content_json: String) -> String {
    let Ok(serde_json::Value::Object(mut obj)) =
        serde_json::from_str::<serde_json::Value>(&content_json)
    else {
        return content_json;
    };
    obj.insert(IMAGE_QR_FIELD.into(), IMAGE_QR_FLAG.into());
    serde_json::Value::Object(obj).to_string()
}

fn luma_on_white(rgba: &image::RgbaImage) -> Vec<u8> {
    rgba.pixels()
        .map(|pixel| {
            let [r, g, b, a] = pixel.0;
            let luma = (u32::from(r) * 77 + u32::from(g) * 150 + u32::from(b) * 29) >> 8;
            let alpha = u32::from(a);
            ((luma * alpha + 255 * (255 - alpha)) / 255) as u8
        })
        .collect()
}

fn contains_image_qr(path: &Path) -> bool {
    if !std::fs::metadata(path).is_ok_and(|meta| meta.len() <= MAX_FILE_BYTES) {
        return false;
    }
    let Ok(decoded) = image::ImageReader::open(path)
        .and_then(|reader| reader.with_guessed_format())
        .map_err(image::ImageError::IoError)
        .and_then(|reader| reader.decode())
    else {
        return false;
    };
    let decoded = if decoded.width().max(decoded.height()) > MAX_DECODE_EDGE {
        decoded.thumbnail(MAX_DECODE_EDGE, MAX_DECODE_EDGE)
    } else {
        decoded
    };
    let rgba = decoded.to_rgba8();
    detector::has_qr_code(
        &luma_on_white(&rgba),
        rgba.width() as usize,
        rgba.height() as usize,
    )
}

async fn scan_sources(sources: Vec<PathBuf>) -> bool {
    let handle = crate::transport_runtime::handle();
    let mut scans = futures::stream::iter(sources.into_iter().map(move |path| {
        let handle = handle.clone();
        async move {
            handle
                .spawn_blocking(move || contains_image_qr(&path))
                .await
                .unwrap_or(false)
        }
    }))
    .buffer_unordered(SCAN_CONCURRENCY);
    while let Some(found) = scans.next().await {
        if found {
            return true;
        }
    }
    false
}

#[derive(Clone)]
pub struct ImageQrScan {
    outcome: tokio::sync::watch::Receiver<Option<bool>>,
    abort: Option<Arc<tokio::task::AbortHandle>>,
}

impl ImageQrScan {
    pub fn start(sources: Vec<PathBuf>) -> Self {
        if sources.is_empty() {
            return Self::known(false);
        }
        let (sender, outcome) = tokio::sync::watch::channel(None);
        let task = crate::transport_runtime::handle().spawn(async move {
            let found = scan_sources(sources).await;
            let _ = sender.send(Some(found));
        });
        Self {
            outcome,
            abort: Some(Arc::new(task.abort_handle())),
        }
    }

    pub fn known(found: bool) -> Self {
        let (_sender, outcome) = tokio::sync::watch::channel(Some(found));
        Self {
            outcome,
            abort: None,
        }
    }

    pub fn found(&self) -> bool {
        *self.outcome.borrow() == Some(true)
    }

    pub async fn wait(&self, timeout: Duration) -> bool {
        let mut outcome = self.outcome.clone();
        let abort = self.abort.clone();
        crate::transport_runtime::handle()
            .spawn(async move {
                match tokio::time::timeout(timeout, outcome.wait_for(Option::is_some)).await {
                    Ok(Ok(value)) => *value == Some(true),
                    Ok(Err(_)) => false,
                    Err(_) => {
                        if let Some(abort) = abort {
                            abort.abort();
                        }
                        false
                    }
                }
            })
            .await
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_is_added_to_object_content() {
        let flagged = with_image_qr_flag(r#"{"t":"hi"}"#.to_string());
        let value: serde_json::Value = serde_json::from_str(&flagged).unwrap();
        assert_eq!(value["t"], "hi");
        assert_eq!(value[IMAGE_QR_FIELD], "true");
        assert_eq!(with_image_qr_flag("plain".to_string()), "plain");
    }

    #[test]
    fn only_still_images_are_scanned() {
        assert!(is_scan_candidate("image/png", Path::new("a.png")));
        assert!(is_scan_candidate("image/jpeg", Path::new("a.jpg")));
        assert!(!is_scan_candidate("image/gif", Path::new("a.gif")));
        assert!(!is_scan_candidate("image/png", Path::new("a.GIF")));
        assert!(!is_scan_candidate("video/mp4", Path::new("a.mp4")));
    }

    #[test]
    fn a_known_scan_reports_its_result() {
        assert!(ImageQrScan::known(true).found());
        assert!(!ImageQrScan::known(false).found());
        assert!(!ImageQrScan::start(Vec::new()).found());
    }

    #[tokio::test]
    async fn a_known_scan_resolves_without_waiting_for_the_timeout() {
        assert!(ImageQrScan::known(true).wait(Duration::from_secs(5)).await);
        assert!(
            !ImageQrScan::start(Vec::new())
                .wait(Duration::from_secs(5))
                .await
        );
    }

    #[test]
    fn transparent_pixels_count_as_white() {
        let image = image::RgbaImage::from_raw(2, 1, vec![0, 0, 0, 0, 0, 0, 0, 255]).unwrap();
        assert_eq!(luma_on_white(&image), vec![255, 0]);
    }
}
