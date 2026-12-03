use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpStatus {
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    pub read_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

impl fmt::Debug for McpStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpStatus")
            .field("running", &self.running)
            .field("port", &self.port)
            .field("read_only", &self.read_only)
            .field("url", &self.url.as_deref().map(redact_url))
            .finish()
    }
}

impl McpStatus {
    pub fn stopped() -> Self {
        Self {
            running: false,
            port: None,
            read_only: false,
            url: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpStartParams {
    #[serde(default)]
    pub read_only: bool,
    pub port: Option<u16>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct McpStartResult {
    pub port: u16,
    pub url: String,
    pub read_only: bool,
}

impl fmt::Debug for McpStartResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpStartResult")
            .field("port", &self.port)
            .field("url", &redact_url(&self.url))
            .field("read_only", &self.read_only)
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallParams {
    pub name: String,
    #[serde(default)]
    pub arguments: serde_json::Value,
}

pub fn mcp_url(port: u16, token: &str) -> String {
    format!("http://127.0.0.1:{port}/mcp?token={token}")
}

pub fn mcp_url_redacted(port: u16) -> String {
    format!("http://127.0.0.1:{port}/mcp")
}

fn redact_url(url: &str) -> &str {
    url.split('?').next().unwrap_or(url)
}
