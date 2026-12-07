use std::sync::Arc;

use anyhow::{Context, Result};
use futures::AsyncReadExt;
use http_client::{AsyncBody, HttpClient, http};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MAX_CAPTCHA_RESPONSE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptchaChallengeMode {
    Pow,
    ChatReaction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptchaRiskTier {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CaptchaPowPayload {
    pub algorithm: String,
    pub salt: String,
    pub difficulty: u8,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CaptchaReactionOption {
    pub id: String,
    pub image: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CaptchaSpoilerPayload {
    pub lens_image: String,
    pub stage_width: u32,
    pub stage_height: u32,
    pub lens_width: u32,
    pub lens_height: u32,
    pub initial_offset_x: u32,
    #[serde(default)]
    pub has_decoy: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CaptchaChatPayload {
    pub bot_name: String,
    pub prompt_text: String,
    pub prompt_image: String,
    pub options: Vec<CaptchaReactionOption>,
    #[serde(default)]
    pub spoiler: Option<CaptchaSpoilerPayload>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CaptchaChallengeResponse {
    pub challenge_id: String,
    pub mode: CaptchaChallengeMode,
    pub risk_tier: CaptchaRiskTier,
    pub expires_in: u64,
    pub pow: CaptchaPowPayload,
    pub chat: Option<CaptchaChatPayload>,
}

#[derive(Clone, Deserialize)]
pub struct CaptchaSolveResponse {
    pub pass_token: String,
    pub expires_in: u64,
    pub mode_used: CaptchaChallengeMode,
}

#[derive(Debug, thiserror::Error)]
pub enum CaptchaApiError {
    #[error("CAPTCHA API error (HTTP {status}, code={code})")]
    Api {
        status: u16,
        code: String,
        retryable: bool,
        retry_after: Option<u64>,
    },
    #[error("CAPTCHA network error on POST {url}: {message}")]
    Network { url: String, message: String },
}

impl CaptchaApiError {
    /// True when the CAPTCHA service is unreachable or failing server-side (network/transport
    /// failure or HTTP 5xx), so callers can fail open and send OTP without a token.
    pub fn is_unavailable(&self) -> bool {
        match self {
            Self::Network { .. } => true,
            Self::Api { status, .. } => (500..600).contains(status),
        }
    }
}

#[derive(Serialize)]
struct ChallengeRequest<'a> {
    site_key: &'a str,
    action: &'a str,
    theme: &'a str,
    locale: &'a str,
    chat_style: &'a str,
}

#[derive(Serialize)]
struct SolveRequest<'a> {
    challenge_id: &'a str,
    pow_nonce: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    option_id: Option<&'a str>,
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    error: String,
    #[serde(default)]
    retryable: bool,
    #[serde(default)]
    retry_after: Option<u64>,
}

/// Client for the standalone `mezon-captcha` service (adaptive invisible PoW + chat-style reactions).
#[derive(Clone)]
pub struct MezonCaptchaClient {
    http: Arc<dyn HttpClient>,
    base_url: String,
    site_key: String,
}

impl MezonCaptchaClient {
    pub fn new(base_url: &str, site_key: &str) -> Self {
        Self {
            http: crate::transport_runtime::http_client_arc(),
            base_url: base_url.trim().trim_end_matches('/').to_string(),
            site_key: site_key.trim().to_string(),
        }
    }

    pub fn is_configured(&self) -> bool {
        !self.base_url.is_empty() && !self.site_key.is_empty()
    }

    pub async fn request_challenge(
        &self,
        action: &str,
        theme: &str,
        locale: &str,
    ) -> Result<CaptchaChallengeResponse> {
        let body = ChallengeRequest {
            site_key: &self.site_key,
            action,
            theme,
            locale,
            chat_style: "spoiler",
        };
        self.post_json("/v1/challenge", &body).await
    }

    pub async fn solve_challenge(
        &self,
        challenge_id: &str,
        pow_nonce: u64,
        option_id: Option<&str>,
    ) -> Result<CaptchaSolveResponse> {
        let body = SolveRequest {
            challenge_id,
            pow_nonce,
            option_id,
        };
        self.post_json("/v1/solve", &body).await
    }

    async fn post_json<B: Serialize, R: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<R> {
        let url = format!("{}{}", self.base_url, path);
        let body_bytes =
            serde_json::to_vec(body).context("Failed to serialize captcha request body")?;

        let request = http::Request::builder()
            .method(http::Method::POST)
            .uri(&url)
            .header("Content-Type", "application/json")
            .body(AsyncBody::from(body_bytes))
            .with_context(|| format!("Failed to build request for POST {url}"))?;

        let mut response =
            self.http
                .send(request)
                .await
                .map_err(|err| CaptchaApiError::Network {
                    url: url.clone(),
                    message: format!("{err:#}"),
                })?;

        let status = response.status();
        let mut resp_bytes = Vec::new();
        response
            .body_mut()
            .take(MAX_CAPTCHA_RESPONSE_BYTES + 1)
            .read_to_end(&mut resp_bytes)
            .await
            .map_err(|err| CaptchaApiError::Network {
                url: url.clone(),
                message: err.to_string(),
            })?;

        if !status.is_success() {
            let parsed = serde_json::from_slice::<ErrorBody>(&resp_bytes).ok();
            let code = parsed
                .as_ref()
                .filter(|b| !b.error.is_empty())
                .map(|b| b.error.clone())
                .unwrap_or_else(|| format!("http_{}", status.as_u16()));
            return Err(CaptchaApiError::Api {
                status: status.as_u16(),
                code,
                retryable: parsed.as_ref().is_some_and(|b| b.retryable),
                retry_after: parsed.and_then(|b| b.retry_after),
            }
            .into());
        }

        serde_json::from_slice(&resp_bytes)
            .with_context(|| format!("Failed to parse JSON response from POST {url}"))
    }
}

pub fn leading_zero_bits(digest: &[u8; 32]) -> u32 {
    let mut bits = 0u32;
    for &byte in digest {
        if byte == 0 {
            bits += 8;
        } else {
            bits += byte.leading_zeros();
            break;
        }
    }
    bits
}

pub fn verify_pow(salt: &str, nonce: u64, difficulty: u8) -> bool {
    let mut hasher = Sha256::new();
    hasher.update(salt.as_bytes());
    hasher.update(b":");
    hasher.update(nonce.to_string().as_bytes());
    let digest: [u8; 32] = hasher.finalize().into();
    leading_zero_bits(&digest) >= u32::from(difficulty)
}

/// CPU-bound SHA-256 Proof-of-Work solver; run on a background executor thread.
pub fn solve_pow(salt: &str, difficulty: u8) -> u64 {
    let mut nonce = 0u64;
    loop {
        if verify_pow(salt, nonce, difficulty) {
            return nonce;
        }
        nonce += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solve_and_verify_pow_roundtrip() {
        let salt = "8c3f10a291bb04018c3f10a291bb0401";
        let nonce = solve_pow(salt, 10);
        assert!(verify_pow(salt, nonce, 10));
    }

    #[test]
    fn unavailable_errors_cover_network_and_5xx_only() {
        let net = CaptchaApiError::Network {
            url: "https://captcha.mezon.ai/v1/challenge".into(),
            message: "dns error: NXDOMAIN".into(),
        };
        assert!(net.is_unavailable());

        for status in [500, 502, 503, 504] {
            let err = CaptchaApiError::Api {
                status,
                code: format!("http_{status}"),
                retryable: false,
                retry_after: None,
            };
            assert!(err.is_unavailable(), "HTTP {status} should fail open");
        }

        for status in [400, 401, 403, 404, 422, 429] {
            let err = CaptchaApiError::Api {
                status,
                code: "rejected".into(),
                retryable: status == 400,
                retry_after: None,
            };
            assert!(!err.is_unavailable(), "HTTP {status} must not fail open");
        }
    }
}
