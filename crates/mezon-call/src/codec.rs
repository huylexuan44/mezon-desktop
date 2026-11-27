use std::io::{Read as _, Write as _};

use anyhow::{Context as _, Result};
use base64::Engine as _;

pub fn compress_sdp(json: &str) -> Result<String> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(json.as_bytes())
        .context("gzip write failed")?;
    let bytes = encoder.finish().context("gzip finish failed")?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

const MAX_SDP_JSON_BYTES: u64 = 256 * 1024;

pub fn decompress_sdp(b64: &str) -> Result<String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64.as_bytes())
        .context("base64 decode failed")?;
    let mut decoder = flate2::read::GzDecoder::new(&bytes[..]).take(MAX_SDP_JSON_BYTES + 1);
    let mut out = String::new();
    decoder
        .read_to_string(&mut out)
        .context("gzip read failed")?;
    anyhow::ensure!(
        out.len() as u64 <= MAX_SDP_JSON_BYTES,
        "decompressed sdp exceeds {MAX_SDP_JSON_BYTES} bytes"
    );
    Ok(out)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OfferPayload {
    #[serde(rename = "type")]
    pub kind: String,
    pub sdp: String,
    #[serde(rename = "callerName", default)]
    pub caller_name: String,
    #[serde(rename = "callerAvatar", default)]
    pub caller_avatar: String,
    #[serde(rename = "sentAt", default, deserialize_with = "de_string_or_number")]
    pub sent_at: String,
    #[serde(rename = "isVideoCall", default)]
    pub is_video_call: bool,
}

fn de_string_or_number<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize as _;
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::String(s) => s,
        serde_json::Value::Number(n) => n.to_string(),
        _ => String::new(),
    })
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AnswerPayload {
    #[serde(rename = "type")]
    pub kind: String,
    pub sdp: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IcePayload {
    pub candidate: String,
    #[serde(rename = "sdpMid", default)]
    pub sdp_mid: Option<String>,
    #[serde(rename = "sdpMLineIndex", default)]
    pub sdp_mline_index: Option<i32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gzip_b64(bytes: &[u8]) -> String {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(bytes).unwrap();
        base64::engine::general_purpose::STANDARD.encode(encoder.finish().unwrap())
    }

    #[test]
    fn decompress_sdp_round_trips_an_offer() {
        let offer = OfferPayload {
            kind: "offer".into(),
            sdp: "v=0\r\no=- 4611731400430051336 2 IN IP4 127.0.0.1\r\ns=-\r\n".repeat(200),
            caller_name: "caller".into(),
            caller_avatar: "https://cdn.mezon.ai/avatar.png".into(),
            sent_at: "1764200000000".into(),
            is_video_call: true,
        };
        let json = serde_json::to_string(&offer).unwrap();
        let decoded = decompress_sdp(&compress_sdp(&json).unwrap()).unwrap();
        assert_eq!(decoded, json);
        let parsed: OfferPayload = serde_json::from_str(&decoded).unwrap();
        assert_eq!(parsed.sdp, offer.sdp);
    }

    #[test]
    fn decompress_sdp_accepts_a_payload_of_exactly_the_cap() {
        let at_cap = "a".repeat(MAX_SDP_JSON_BYTES as usize);
        assert_eq!(
            decompress_sdp(&gzip_b64(at_cap.as_bytes())).unwrap(),
            at_cap
        );
    }

    #[test]
    fn decompress_sdp_rejects_a_payload_one_byte_over_the_cap() {
        let over_cap = "a".repeat(MAX_SDP_JSON_BYTES as usize + 1);
        assert!(decompress_sdp(&gzip_b64(over_cap.as_bytes())).is_err());
    }

    #[test]
    fn decompress_sdp_stops_inflating_a_gzip_bomb_at_the_cap() {
        let mut payload = vec![b'a'; MAX_SDP_JSON_BYTES as usize + 1];
        payload.resize(payload.len() + 32 * 1024 * 1024, 0xFF);
        let bomb = gzip_b64(&payload);
        assert!(bomb.len() < 128 * 1024);
        let error = decompress_sdp(&bomb).unwrap_err();
        assert!(error.to_string().contains("exceeds"), "{error:#}");
    }
}
