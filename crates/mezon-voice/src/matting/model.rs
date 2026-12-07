use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mezon_matte::{HardwareBackend, MatteConfig, MatteEngine};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};

use crate::runtime;

pub const MODEL_FILE: &str = "mezon_matte_v2_pro.onnx";
const MODEL_META_FILE: &str = "mezon_matte_v2_pro.json";
pub const DEFAULT_MODEL_URL: &str = "https://cdn.komu.vn/matte/mezon_matte_v2_pro.onnx";

pub const FACE_DETECTOR_FILE: &str = "face_detection_yunet_2023mar.onnx";
pub const FACE_LANDMARKS_FILE: &str = "face_landmarks_478.onnx";
pub const DEFAULT_FACE_DETECTOR_URL: &str =
    "https://cdn.komu.vn/matte/face_detection_yunet_2023mar.onnx";
pub const DEFAULT_FACE_LANDMARKS_URL: &str = "https://cdn.komu.vn/matte/face_landmarks_478.onnx";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);
const RETRY_COOLDOWN: Duration = Duration::from_secs(30);
const FACE_RETRY_COOLDOWN: Duration = Duration::from_secs(120);

struct ModelSlot {
    model: Option<Arc<[u8]>>,
    generation: u64,
    loading: bool,
    refreshed: bool,
    error: Option<String>,
    last_attempt: Option<Instant>,
}

struct ModelFile {
    model: Vec<u8>,
    etag: Option<String>,
}

pub(super) enum ModelLookup {
    Ready { bytes: Arc<[u8]>, generation: u64 },
    Loading,
    Unavailable,
}

static MODEL: Mutex<ModelSlot> = Mutex::new(ModelSlot {
    model: None,
    generation: 0,
    loading: false,
    refreshed: false,
    error: None,
    last_attempt: None,
});

/// Starts downloading / validating `mezon_matte_v2_pro.onnx` in the background if not
/// already ready or in progress. Safe to call repeatedly from UI or camera threads.
pub fn prefetch_model() {
    let mut slot = MODEL.lock();
    if slot.loading || slot.refreshed {
        return;
    }
    if slot.model.is_none()
        && let Some(last) = slot.last_attempt
        && last.elapsed() < RETRY_COOLDOWN
    {
        return;
    }
    start_model_load(&mut slot);
}

/// Non-blocking lookup for the camera capture thread.
/// Starts a background download on first call (or after retry cooldown) and returns
/// immediately so the camera loop never stalls while downloading the 28.6 MB model.
pub(super) fn try_model_bytes() -> ModelLookup {
    let mut slot = MODEL.lock();
    if let Some(bytes) = &slot.model {
        return ModelLookup::Ready {
            bytes: bytes.clone(),
            generation: slot.generation,
        };
    }
    if slot.loading {
        return ModelLookup::Loading;
    }
    if let Some(last) = slot.last_attempt
        && last.elapsed() < RETRY_COOLDOWN
    {
        return ModelLookup::Unavailable;
    }
    start_model_load(&mut slot);
    if slot.loading {
        ModelLookup::Loading
    } else {
        ModelLookup::Unavailable
    }
}

pub(super) fn model_url() -> String {
    std::env::var("MEZON_MATTE_MODEL_URL")
        .ok()
        .filter(|url| !url.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_MODEL_URL.to_string())
}

fn cache_dir() -> Option<PathBuf> {
    dirs::cache_dir().map(|base| base.join("mezon").join("matte"))
}

fn start_model_load(slot: &mut ModelSlot) {
    slot.loading = true;
    slot.last_attempt = Some(Instant::now());
    let spawned = std::thread::Builder::new()
        .name("mezon-matte-model".into())
        .spawn(|| {
            let loaded = load_model();
            let mut slot = MODEL.lock();
            slot.loading = false;
            match loaded {
                Ok(LoadOutcome::Updated(model)) => {
                    slot.model = Some(model.into());
                    slot.generation = slot.generation.saturating_add(1);
                    slot.refreshed = true;
                    slot.error = None;
                }
                Ok(LoadOutcome::UnchangedCached) => {
                    slot.refreshed = true;
                    slot.error = None;
                }
                Err(error) => {
                    tracing::warn!("Mezon-Matte model unavailable: {error}");
                    slot.error = Some(error);
                }
            }
        });
    if let Err(error) = spawned {
        slot.loading = false;
        slot.error = Some(error.to_string());
    }
}

enum LoadOutcome {
    Updated(Vec<u8>),
    UnchangedCached,
}

fn validate_model_bytes(bytes: &[u8]) -> Result<(), String> {
    let config = MatteConfig {
        num_threads: 1,
        backend: HardwareBackend::Cpu,
        ..Default::default()
    };
    MatteEngine::from_memory(bytes, config)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn load_model() -> Result<LoadOutcome, String> {
    // 1. Explicit local override for development/testing
    if let Ok(override_path) = std::env::var("MEZON_MATTE_MODEL_PATH")
        && !override_path.trim().is_empty()
    {
        let bytes = std::fs::read(&override_path)
            .map_err(|e| format!("failed to read MEZON_MATTE_MODEL_PATH '{override_path}': {e}"))?;
        validate_model_bytes(&bytes)?;
        tracing::info!(
            path = %override_path,
            bytes = bytes.len(),
            "Mezon-Matte model loaded from MEZON_MATTE_MODEL_PATH"
        );
        return Ok(LoadOutcome::Updated(bytes));
    }

    // 2. Check on-disk cache first and expose it immediately before CDN ETag refresh.
    //    `read_cached_model` already verifies SHA-256 against metadata saved after prior
    //    ORT validation, avoiding a redundant ~250ms throwaway Session build on warm startup.
    let dir = cache_dir();
    let cached = dir.as_deref().and_then(read_cached_model);

    let mut published_cached = false;
    if let Some(cached) = &cached {
        let mut slot = MODEL.lock();
        if slot.model.is_none() {
            slot.model = Some(cached.model.clone().into());
            slot.generation = slot.generation.saturating_add(1);
            published_cached = true;
        }
    }

    // 3. Download or refresh from CDN using If-None-Match ETag
    let url = model_url();
    let etag = cached.as_ref().and_then(|c| c.etag.clone());
    let fresh = runtime::runtime()
        .block_on(download_model(&url, etag))
        .and_then(|downloaded| match downloaded {
            Some(file) => validate_model_bytes(&file.model).map(|()| Some(file)),
            None => Ok(None),
        });

    match (fresh, cached) {
        (Ok(Some(file)), _) => {
            tracing::info!(
                url = %url,
                bytes = file.model.len(),
                "Mezon-Matte V2 Pro FP32 model downloaded from CDN"
            );
            if let Some(dir) = &dir
                && let Err(error) = save_model(dir, &file)
            {
                tracing::warn!("Mezon-Matte model cache write failed: {error}");
            }
            Ok(LoadOutcome::Updated(file.model))
        }
        (Ok(None), Some(_)) => {
            tracing::info!("Mezon-Matte V2 Pro FP32 cached model is up to date");
            Ok(LoadOutcome::UnchangedCached)
        }
        (Err(error), Some(cached)) => {
            tracing::warn!(
                url = %url,
                "Mezon-Matte CDN refresh failed, using cached copy: {error}"
            );
            if published_cached {
                Ok(LoadOutcome::UnchangedCached)
            } else {
                Ok(LoadOutcome::Updated(cached.model))
            }
        }
        (Ok(None), None) => Err("Mezon-Matte model cache is missing".into()),
        (Err(error), None) => {
            // Optional local fallback for offline development
            if let Some(bytes) = read_local_fallback() {
                tracing::info!(
                    bytes = bytes.len(),
                    "Mezon-Matte CDN unavailable ({error}); using local fallback model"
                );
                return Ok(LoadOutcome::Updated(bytes));
            }
            Err(error)
        }
    }
}

fn read_local_fallback() -> Option<Vec<u8>> {
    let candidates = [
        PathBuf::from("crates/mezon-voice/assets").join(MODEL_FILE),
        PathBuf::from("assets").join(MODEL_FILE),
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(&path)
            && !bytes.is_empty()
            && validate_model_bytes(&bytes).is_ok()
        {
            return Some(bytes);
        }
    }
    None
}

fn read_cached_model(dir: &Path) -> Option<ModelFile> {
    let meta = std::fs::read(dir.join(MODEL_META_FILE)).ok()?;
    let meta: serde_json::Value = serde_json::from_slice(&meta).ok()?;
    let model = std::fs::read(dir.join(MODEL_FILE)).ok()?;
    if meta.get("sha256")?.as_str()? != sha256_hex(&model) {
        return None;
    }
    let etag = meta
        .get("etag")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    Some(ModelFile { model, etag })
}

async fn download_model(url: &str, etag: Option<String>) -> Result<Option<ModelFile>, String> {
    let client = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(DOWNLOAD_TIMEOUT)
        .build()
        .map_err(|error| error.to_string())?;
    let mut request = client.get(url);
    if let Some(etag) = &etag {
        request = request.header(reqwest::header::IF_NONE_MATCH, etag);
    }
    let response = request
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| error.to_string())?;
    if response.status() == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(None);
    }
    let etag = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let model = response.bytes().await.map_err(|error| error.to_string())?;
    Ok(Some(ModelFile {
        model: model.to_vec(),
        etag,
    }))
}

fn save_model(dir: &Path, file: &ModelFile) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    write_atomically(&dir.join(MODEL_FILE), &file.model)?;
    let meta = serde_json::json!({ "etag": file.etag, "sha256": sha256_hex(&file.model) });
    write_atomically(&dir.join(MODEL_META_FILE), meta.to_string().as_bytes())
}

fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let partial = path.with_extension("part");
    std::fs::write(&partial, bytes)?;
    std::fs::rename(&partial, path)
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

struct FaceModelsSlot {
    pair: Option<(Arc<[u8]>, Arc<[u8]>)>,
    generation: u64,
    loading: bool,
    last_attempt: Option<Instant>,
}

pub(super) enum FaceModelLookup {
    Ready {
        yunet: Arc<[u8]>,
        landmarks: Arc<[u8]>,
        generation: u64,
    },
    Loading,
    Unavailable,
}

static FACE_MODELS: Mutex<FaceModelsSlot> = Mutex::new(FaceModelsSlot {
    pair: None,
    generation: 0,
    loading: false,
    last_attempt: None,
});

/// Starts loading/caching the optional YuNet + 478-point MediaPipe FaceTracker ONNX models
/// in the background so studio beauty gains iris catchlights, 3D contour, and zero-BG-warp sculpting.
pub fn prefetch_face_models() {
    let mut slot = FACE_MODELS.lock();
    if slot.pair.is_some() || slot.loading {
        return;
    }
    if let Some(last) = slot.last_attempt
        && last.elapsed() < FACE_RETRY_COOLDOWN
    {
        return;
    }
    start_face_models_load(&mut slot);
}

pub(super) fn try_face_model_bytes() -> FaceModelLookup {
    let mut slot = FACE_MODELS.lock();
    if let Some((yunet, landmarks)) = &slot.pair {
        return FaceModelLookup::Ready {
            yunet: yunet.clone(),
            landmarks: landmarks.clone(),
            generation: slot.generation,
        };
    }
    if slot.loading {
        return FaceModelLookup::Loading;
    }
    if let Some(last) = slot.last_attempt
        && last.elapsed() < FACE_RETRY_COOLDOWN
    {
        return FaceModelLookup::Unavailable;
    }
    start_face_models_load(&mut slot);
    if slot.loading {
        FaceModelLookup::Loading
    } else {
        FaceModelLookup::Unavailable
    }
}

fn start_face_models_load(slot: &mut FaceModelsSlot) {
    slot.loading = true;
    slot.last_attempt = Some(Instant::now());
    let spawned = std::thread::Builder::new()
        .name("mezon-face-models".into())
        .spawn(|| {
            let loaded = load_face_models();
            let mut slot = FACE_MODELS.lock();
            slot.loading = false;
            match loaded {
                Ok((yunet, landmarks)) => {
                    slot.pair = Some((yunet.into(), landmarks.into()));
                    slot.generation = slot.generation.saturating_add(1);
                }
                Err(error) => {
                    tracing::debug!(
                        "Optional 478-pt FaceTracker models unavailable ({error}); beauty will use skin-color mode"
                    );
                }
            }
        });
    if spawned.is_err() {
        slot.loading = false;
    }
}

fn face_model_candidates(env_key: &str, filename: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(p) = std::env::var(env_key)
        && !p.trim().is_empty()
    {
        out.push(PathBuf::from(p));
    }
    if let Ok(matte_path) = std::env::var("MEZON_MATTE_MODEL_PATH")
        && let Some(parent) = Path::new(&matte_path).parent()
    {
        out.push(parent.join(filename));
    }
    if let Some(dir) = cache_dir() {
        out.push(dir.join(filename));
    }
    out.push(PathBuf::from("crates/mezon-voice/assets").join(filename));
    out.push(PathBuf::from("assets").join(filename));
    out.push(PathBuf::from("../mezon-matte/model_v2/weights").join(filename));
    out
}

fn read_first_valid_file(candidates: &[PathBuf]) -> Option<(Vec<u8>, PathBuf)> {
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path)
            && !bytes.is_empty()
        {
            return Some((bytes, path.clone()));
        }
    }
    None
}

fn validate_and_cache_face_models(
    yunet: &[u8],
    landmarks: &[u8],
    dir: Option<&Path>,
    cache_det: bool,
    cache_lms: bool,
) -> Result<(), String> {
    // Validate both ONNX sessions BEFORE caching or publishing so a bad download never poisons the cache.
    mezon_matte::FaceTracker::from_memory(yunet, landmarks, 1).map_err(|e| e.to_string())?;
    if (cache_det || cache_lms)
        && let Some(dir) = dir
    {
        if let Err(err) = std::fs::create_dir_all(dir) {
            tracing::warn!("FaceTracker model cache dir create failed: {err}");
        } else {
            if cache_det && let Err(err) = write_atomically(&dir.join(FACE_DETECTOR_FILE), yunet) {
                tracing::warn!("FaceTracker detector cache write failed: {err}");
            }
            if cache_lms
                && let Err(err) = write_atomically(&dir.join(FACE_LANDMARKS_FILE), landmarks)
            {
                tracing::warn!("FaceTracker landmarks cache write failed: {err}");
            }
        }
    }
    Ok(())
}

fn load_face_models() -> Result<(Vec<u8>, Vec<u8>), String> {
    let dir = cache_dir();
    let is_in_cache = |path: &Path, filename: &str| -> bool {
        dir.as_ref().is_some_and(|c| path == c.join(filename))
    };

    let mut det_local = read_first_valid_file(&face_model_candidates(
        "MEZON_FACE_DETECTOR_PATH",
        FACE_DETECTOR_FILE,
    ));
    let mut lms_local = read_first_valid_file(&face_model_candidates(
        "MEZON_FACE_LANDMARKS_PATH",
        FACE_LANDMARKS_FILE,
    ));

    if det_local.is_some() && lms_local.is_some() {
        let (d, d_path) = det_local.take().expect("checked is_some above");
        let (l, l_path) = lms_local.take().expect("checked is_some above");
        match mezon_matte::FaceTracker::from_memory(&d, &l, 1) {
            Ok(_) => {
                tracing::info!(
                    yunet_bytes = d.len(),
                    landmarks_bytes = l.len(),
                    "478-point FaceTracker models loaded"
                );
                return Ok((d, l));
            }
            Err(err) => {
                let d_cached = is_in_cache(&d_path, FACE_DETECTOR_FILE);
                let l_cached = is_in_cache(&l_path, FACE_LANDMARKS_FILE);
                if !d_cached && !l_cached {
                    return Err(err.to_string());
                }
                tracing::warn!(
                    "Cached FaceTracker models failed validation ({err}); discarding corrupt cache"
                );
                if d_cached {
                    let _ = std::fs::remove_file(&d_path);
                } else {
                    det_local = Some((d, d_path));
                }
                if l_cached {
                    let _ = std::fs::remove_file(&l_path);
                } else {
                    lms_local = Some((l, l_path));
                }
            }
        }
    }

    let det_url = std::env::var("MEZON_FACE_DETECTOR_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_FACE_DETECTOR_URL.to_string());
    let lms_url = std::env::var("MEZON_FACE_LANDMARKS_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_FACE_LANDMARKS_URL.to_string());

    let det_cached_path = det_local
        .as_ref()
        .filter(|(_, p)| is_in_cache(p, FACE_DETECTOR_FILE))
        .map(|(_, p)| p.clone());
    let lms_cached_path = lms_local
        .as_ref()
        .filter(|(_, p)| is_in_cache(p, FACE_LANDMARKS_FILE))
        .map(|(_, p)| p.clone());

    let downloaded_det = det_local.is_none();
    let yunet = match det_local {
        Some((bytes, _)) => bytes,
        None => {
            runtime::runtime()
                .block_on(download_model(&det_url, None))?
                .ok_or_else(|| "missing face detector payload".to_string())?
                .model
        }
    };
    let downloaded_lms = lms_local.is_none();
    let landmarks = match lms_local {
        Some((bytes, _)) => bytes,
        None => {
            runtime::runtime()
                .block_on(download_model(&lms_url, None))?
                .ok_or_else(|| "missing face landmarks payload".to_string())?
                .model
        }
    };

    if let Err(err) = validate_and_cache_face_models(
        &yunet,
        &landmarks,
        dir.as_deref(),
        downloaded_det,
        downloaded_lms,
    ) {
        if let Some(p) = det_cached_path {
            let _ = std::fs::remove_file(p);
        }
        if let Some(p) = lms_cached_path {
            let _ = std::fs::remove_file(p);
        }
        return Err(err);
    }

    tracing::info!(
        yunet_bytes = yunet.len(),
        landmarks_bytes = landmarks.len(),
        "478-point FaceTracker models loaded"
    );
    Ok((yunet, landmarks))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_and_read_cached_model_verifies_sha256_and_etag() {
        let dir =
            std::env::temp_dir().join(format!("mezon_matte_cache_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let file = ModelFile {
            model: b"mock-onnx-payload".to_vec(),
            etag: Some("\"v2-pro-etag\"".to_string()),
        };
        save_model(&dir, &file).expect("save cached model");

        let loaded = read_cached_model(&dir).expect("read cached model");
        assert_eq!(loaded.model, file.model);
        assert_eq!(loaded.etag.as_deref(), Some("\"v2-pro-etag\""));

        // Corrupt cached bytes and ensure SHA-256 verification rejects it
        std::fs::write(dir.join(MODEL_FILE), b"corrupted").expect("corrupt model");
        assert!(read_cached_model(&dir).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_face_models_are_not_written_to_cache() {
        let dir =
            std::env::temp_dir().join(format!("mezon_face_cache_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let err = validate_and_cache_face_models(
            b"<html>bad 200</html>",
            b"<html>bad 200</html>",
            Some(&dir),
            true,
            true,
        );
        assert!(err.is_err());
        assert!(!dir.join(FACE_DETECTOR_FILE).exists());
        assert!(!dir.join(FACE_LANDMARKS_FILE).exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
