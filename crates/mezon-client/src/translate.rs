use std::time::Duration;

use anyhow::{Context as _, Result};
use futures::AsyncReadExt as _;
use http_client::{AsyncBody, HttpClient as _, http};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::transport_runtime::{http_client, runtime};

pub const DEFAULT_TRANSLATE_API_URL: &str = "https://talk.mezon.vn/api/translate";
pub const MAX_TRANSLATE_TEXT_LENGTH: usize = 12_000;
pub const MAX_BATCH_ITEMS: usize = 32;
pub const MAX_BATCH_TOTAL_CHARS: usize = 24_000;

const TRANSLATE_TIMEOUT: Duration = Duration::from_secs(30);
const TRANSLATE_MAX_RESPONSE_BYTES: usize = 512 * 1024;
const ERROR_PREVIEW_MAX_CHARS: usize = 240;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranslateRequest {
    pub text: String,
    pub target_lang: String,
    pub source_lang: String,
    pub tone: String,
    pub preserve_formatting: bool,
}

impl TranslateRequest {
    pub fn new(text: impl Into<String>, target_lang: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            target_lang: target_lang.into(),
            source_lang: "auto".to_string(),
            tone: "natural".to_string(),
            preserve_formatting: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TranslateResponse {
    pub translated_text: String,
    #[serde(default)]
    pub source_lang: String,
    #[serde(default)]
    pub target_lang: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub latency_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranslateBatchRequest {
    pub texts: Vec<String>,
    pub target_lang: String,
    pub source_lang: String,
    pub tone: String,
    pub preserve_formatting: bool,
}

impl TranslateBatchRequest {
    pub fn new(texts: Vec<String>, target_lang: impl Into<String>) -> Self {
        Self {
            texts,
            target_lang: target_lang.into(),
            source_lang: "auto".to_string(),
            tone: "natural".to_string(),
            preserve_formatting: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TranslateBatchResponse {
    pub translations: Vec<String>,
    #[serde(default)]
    pub source_lang: String,
    #[serde(default)]
    pub target_lang: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub latency_ms: f64,
}

pub fn normalize_translate_url(configured: &str) -> String {
    let trimmed = configured.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return DEFAULT_TRANSLATE_API_URL.to_string();
    }
    if let Some(base) = trimmed.strip_suffix("/translate/batch") {
        return format!("{base}/translate");
    }
    if trimmed.ends_with("/translate") {
        return trimmed.to_string();
    }
    format!("{trimmed}/api/translate")
}

pub fn normalize_translate_batch_url(configured: &str) -> String {
    let trimmed = configured.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return format!("{DEFAULT_TRANSLATE_API_URL}/batch");
    }
    if trimmed.ends_with("/translate/batch") {
        return trimmed.to_string();
    }
    if trimmed.ends_with("/api/translate") || trimmed.ends_with("/v1/translate") {
        return format!("{trimmed}/batch");
    }
    if let Some(base) = trimmed.strip_suffix("/translate") {
        return format!("{base}/api/translate/batch");
    }
    format!("{trimmed}/api/translate/batch")
}

pub fn validate_translate_text(text: &str) -> Result<()> {
    if text.trim().is_empty() {
        anyhow::bail!("text must not be empty");
    }
    let char_count = text.chars().count();
    if char_count > MAX_TRANSLATE_TEXT_LENGTH {
        anyhow::bail!(
            "text exceeds maximum limit of {MAX_TRANSLATE_TEXT_LENGTH} characters (got {char_count})"
        );
    }
    Ok(())
}

pub fn validate_target_lang(target_lang: &str) -> Result<()> {
    let trimmed = target_lang.trim();
    if trimmed.is_empty() {
        anyhow::bail!("target_lang must not be empty");
    }
    if trimmed.eq_ignore_ascii_case("auto") || trimmed.eq_ignore_ascii_case("detect") {
        anyhow::bail!("target_lang must be a specific language, not '{trimmed}'");
    }
    Ok(())
}

pub fn validate_batch_texts(texts: &[String]) -> Result<()> {
    if texts.is_empty() {
        anyhow::bail!("texts must not be empty");
    }
    if texts.len() > MAX_BATCH_ITEMS {
        anyhow::bail!(
            "batch exceeds maximum limit of {MAX_BATCH_ITEMS} items (got {})",
            texts.len()
        );
    }
    let mut total_chars = 0usize;
    let mut has_non_empty = false;
    for (idx, item) in texts.iter().enumerate() {
        if !item.trim().is_empty() {
            has_non_empty = true;
        }
        let len = item.chars().count();
        if len > MAX_TRANSLATE_TEXT_LENGTH {
            anyhow::bail!(
                "texts[{idx}] exceeds maximum limit of {MAX_TRANSLATE_TEXT_LENGTH} characters (got {len})"
            );
        }
        total_chars = total_chars.saturating_add(len);
    }
    if !has_non_empty {
        anyhow::bail!("batch must contain at least one non-empty text");
    }
    if total_chars > MAX_BATCH_TOTAL_CHARS {
        anyhow::bail!(
            "total batch size exceeds maximum limit of {MAX_BATCH_TOTAL_CHARS} characters (got {total_chars})"
        );
    }
    Ok(())
}

pub fn extract_error_detail(status: http::StatusCode, body: &[u8]) -> String {
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(body)
        && let Some(detail) = value.get("detail")
    {
        if let Some(message) = detail.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return message.to_string();
        }
        if let Some(first_msg) = detail
            .as_array()
            .and_then(|items| items.first())
            .and_then(|item| item.get("msg"))
            .and_then(|msg| msg.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return first_msg.to_string();
        }
    }

    let raw = String::from_utf8_lossy(body);
    let preview: String = raw.trim().chars().take(ERROR_PREVIEW_MAX_CHARS).collect();
    if preview.is_empty() {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status}: {preview}")
    }
}

pub async fn translate_text(
    api_url: &str,
    text: &str,
    target_lang: &str,
) -> Result<TranslateResponse> {
    let request = TranslateRequest::new(text, target_lang);
    translate_request(api_url, request).await
}

pub async fn translate_request(
    api_url: &str,
    request: TranslateRequest,
) -> Result<TranslateResponse> {
    validate_translate_text(&request.text)?;
    validate_target_lang(&request.target_lang)?;
    let endpoint = normalize_translate_url(api_url);
    post_json(endpoint, &request).await
}

pub async fn translate_batch(
    api_url: &str,
    texts: Vec<String>,
    target_lang: &str,
) -> Result<TranslateBatchResponse> {
    let request = TranslateBatchRequest::new(texts, target_lang);
    translate_batch_request(api_url, request).await
}

pub async fn translate_batch_request(
    api_url: &str,
    request: TranslateBatchRequest,
) -> Result<TranslateBatchResponse> {
    validate_batch_texts(&request.texts)?;
    validate_target_lang(&request.target_lang)?;
    let endpoint = normalize_translate_batch_url(api_url);
    post_json(endpoint, &request).await
}

async fn post_json<Req: Serialize, Res: DeserializeOwned + Send + 'static>(
    endpoint: String,
    payload: &Req,
) -> Result<Res> {
    if !(endpoint.starts_with("http://") || endpoint.starts_with("https://")) {
        anyhow::bail!("unsupported translate url scheme");
    }
    let body_bytes =
        serde_json::to_vec(payload).context("failed to serialize translation request")?;

    runtime()
        .spawn(async move {
            let request = http::Request::builder()
                .method(http::Method::POST)
                .uri(&endpoint)
                .header(http::header::CONTENT_TYPE, "application/json")
                .header(http::header::ACCEPT, "application/json")
                .body(AsyncBody::from(body_bytes))?;
            let outcome = tokio::time::timeout(TRANSLATE_TIMEOUT, async move {
                let mut response = http_client().send(request).await?;
                let status = response.status();
                let mut bytes = Vec::new();
                let mut limited = response
                    .body_mut()
                    .take((TRANSLATE_MAX_RESPONSE_BYTES + 1) as u64);
                limited.read_to_end(&mut bytes).await?;
                if bytes.len() > TRANSLATE_MAX_RESPONSE_BYTES {
                    anyhow::bail!(
                        "translation response exceeded {TRANSLATE_MAX_RESPONSE_BYTES} bytes"
                    );
                }
                if !status.is_success() {
                    anyhow::bail!("{}", extract_error_detail(status, &bytes));
                }
                let parsed: Res = serde_json::from_slice(&bytes)
                    .context("failed to parse translation response")?;
                Ok(parsed)
            })
            .await;
            match outcome {
                Ok(inner) => inner,
                Err(_) => anyhow::bail!(
                    "translation request timed out after {}s",
                    TRANSLATE_TIMEOUT.as_secs()
                ),
            }
        })
        .await
        .map_err(|e| anyhow::anyhow!("translation task failed: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_single_and_batch_translate_urls() {
        assert_eq!(
            normalize_translate_url("https://talk.mezon.vn"),
            "https://talk.mezon.vn/api/translate"
        );
        assert_eq!(
            normalize_translate_url("https://talk.mezon.vn/"),
            "https://talk.mezon.vn/api/translate"
        );
        assert_eq!(
            normalize_translate_url("https://talk.mezon.vn/api/translate"),
            "https://talk.mezon.vn/api/translate"
        );
        assert_eq!(
            normalize_translate_url("https://talk.mezon.vn/api/translate/"),
            "https://talk.mezon.vn/api/translate"
        );
        assert_eq!(
            normalize_translate_url("https://talk.mezon.vn/v1/translate"),
            "https://talk.mezon.vn/v1/translate"
        );
        assert_eq!(
            normalize_translate_url("https://talk.mezon.vn/api/translate/batch"),
            "https://talk.mezon.vn/api/translate"
        );
        assert_eq!(normalize_translate_url("   "), DEFAULT_TRANSLATE_API_URL);

        assert_eq!(
            normalize_translate_batch_url("https://talk.mezon.vn"),
            "https://talk.mezon.vn/api/translate/batch"
        );
        assert_eq!(
            normalize_translate_batch_url("https://talk.mezon.vn/api/translate"),
            "https://talk.mezon.vn/api/translate/batch"
        );
        assert_eq!(
            normalize_translate_batch_url("https://talk.mezon.vn/api/translate/"),
            "https://talk.mezon.vn/api/translate/batch"
        );
        assert_eq!(
            normalize_translate_batch_url("https://talk.mezon.vn/v1/translate"),
            "https://talk.mezon.vn/v1/translate/batch"
        );
        assert_eq!(
            normalize_translate_batch_url("https://talk.mezon.vn/translate"),
            "https://talk.mezon.vn/api/translate/batch"
        );
        assert_eq!(
            normalize_translate_batch_url("https://talk.mezon.vn/api/translate/batch/"),
            "https://talk.mezon.vn/api/translate/batch"
        );
    }

    #[test]
    fn serializes_and_deserializes_request_and_response() {
        let req = TranslateRequest::new("Hello world", "vi");
        let json = serde_json::to_value(&req).unwrap();
        assert_eq!(json["text"], "Hello world");
        assert_eq!(json["target_lang"], "vi");
        assert_eq!(json["source_lang"], "auto");
        assert_eq!(json["tone"], "natural");
        assert_eq!(json["preserve_formatting"], true);

        let full_resp: TranslateResponse = serde_json::from_str(
            r#"{
                "translated_text": "Xin chào thế giới",
                "source_lang": "auto",
                "target_lang": "Vietnamese",
                "model": "Qwen4",
                "latency_ms": 142.5,
                "usage": {"total_tokens": 42}
            }"#,
        )
        .unwrap();
        assert_eq!(full_resp.translated_text, "Xin chào thế giới");
        assert_eq!(full_resp.target_lang, "Vietnamese");
        assert_eq!(full_resp.model, "Qwen4");
        assert!((full_resp.latency_ms - 142.5).abs() < f64::EPSILON);

        let minimal_resp: TranslateResponse =
            serde_json::from_str(r#"{"translated_text": "Bonjour"}"#).unwrap();
        assert_eq!(minimal_resp.translated_text, "Bonjour");
        assert!(minimal_resp.source_lang.is_empty());
        assert_eq!(minimal_resp.latency_ms, 0.0);

        let batch_req = TranslateBatchRequest::new(vec!["Hi".into(), "Bye".into()], "ja");
        let batch_json = serde_json::to_value(&batch_req).unwrap();
        assert_eq!(batch_json["texts"], serde_json::json!(["Hi", "Bye"]));
        assert_eq!(batch_json["target_lang"], "ja");

        let batch_resp: TranslateBatchResponse =
            serde_json::from_str(r#"{"translations": ["こんにちは", "さようなら"]}"#).unwrap();
        assert_eq!(batch_resp.translations, vec!["こんにちは", "さようなら"]);
    }

    #[test]
    fn extracts_fastapi_error_details() {
        assert_eq!(
            extract_error_detail(
                http::StatusCode::BAD_REQUEST,
                br#"{"detail":"text parameter is required."}"#,
            ),
            "text parameter is required."
        );
        assert_eq!(
            extract_error_detail(
                http::StatusCode::UNPROCESSABLE_ENTITY,
                br#"{"detail":[{"loc":["body","text"],"msg":"Field required"}]}"#,
            ),
            "Field required"
        );
        assert_eq!(
            extract_error_detail(http::StatusCode::BAD_GATEWAY, b"upstream error"),
            "HTTP 502 Bad Gateway: upstream error"
        );
        assert_eq!(
            extract_error_detail(http::StatusCode::SERVICE_UNAVAILABLE, b""),
            "HTTP 503 Service Unavailable"
        );
    }

    #[test]
    fn validates_text_length_and_target_lang() {
        assert!(validate_translate_text("").is_err());
        assert!(validate_translate_text("   \n\t ").is_err());
        assert!(validate_translate_text("Hello").is_ok());

        let exact_limit = "a".repeat(MAX_TRANSLATE_TEXT_LENGTH);
        assert!(validate_translate_text(&exact_limit).is_ok());
        let over_limit = "a".repeat(MAX_TRANSLATE_TEXT_LENGTH + 1);
        assert!(validate_translate_text(&over_limit).is_err());

        // Multibyte characters count by Unicode scalar value, matching FastAPI's len().
        let unicode_ok = "あ".repeat(MAX_TRANSLATE_TEXT_LENGTH);
        assert!(validate_translate_text(&unicode_ok).is_ok());

        assert!(validate_target_lang("").is_err());
        assert!(validate_target_lang("auto").is_err());
        assert!(validate_target_lang("AUTO").is_err());
        assert!(validate_target_lang("vi").is_ok());
        assert!(validate_target_lang("Ukrainian").is_ok());

        assert!(validate_batch_texts(&[]).is_err());
        assert!(validate_batch_texts(&["  ".into()]).is_err());
        assert!(validate_batch_texts(&["hello".into()]).is_ok());
        let too_many: Vec<String> = (0..=MAX_BATCH_ITEMS).map(|_| "x".into()).collect();
        assert!(validate_batch_texts(&too_many).is_err());
    }
}
