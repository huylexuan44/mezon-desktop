use crate::protocol::McpStatus;
use anyhow::Context as _;
use base64::Engine as _;
use rand::TryRngCore as _;
use std::path::{Path, PathBuf};

const STATE_FILE: &str = "mcp-state.json";
const TOKEN_FILE: &str = "mcp-token";
const TOKEN_BYTES: usize = 32;

fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("mezon")
}

pub fn state_path() -> PathBuf {
    config_dir().join(STATE_FILE)
}

pub fn token_path() -> PathBuf {
    config_dir().join(TOKEN_FILE)
}

fn write_file_private(path: &Path, data: &[u8]) -> anyhow::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;

    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};

        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("open {}", path.display()))?;

        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("chmod {}", path.display()))?;

        file.write_all(data)
            .with_context(|| format!("write {}", path.display()))?;
    }

    #[cfg(not(unix))]
    {
        std::fs::write(path, data).with_context(|| format!("write {}", path.display()))?;
    }

    Ok(())
}

pub fn load_or_create_token() -> anyhow::Result<String> {
    load_or_create_token_at(&token_path())
}

pub fn load_or_create_token_at(path: &Path) -> anyhow::Result<String> {
    if let Ok(contents) = std::fs::read_to_string(path) {
        let trimmed = contents.trim();
        if trimmed.len() >= TOKEN_BYTES && trimmed.bytes().all(|b| b.is_ascii_graphic()) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
            }
            return Ok(trimmed.to_string());
        }
    }

    let mut bytes = [0u8; TOKEN_BYTES];
    rand::rngs::OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|e| anyhow::anyhow!("OS RNG failed: {e}"))?;
    let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    write_file_private(path, token.as_bytes())?;
    Ok(token)
}

pub fn write_state(status: &McpStatus) -> anyhow::Result<()> {
    write_state_at(&state_path(), status)
}

pub fn write_state_at(path: &Path, status: &McpStatus) -> anyhow::Result<()> {
    let data = serde_json::to_string_pretty(status)?;
    write_file_private(path, data.as_bytes())
}

pub fn read_state() -> Option<McpStatus> {
    let path = state_path();
    let data = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&data).ok()
}

pub fn clear_state() {
    let path = state_path();
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_stable_across_reloads_and_regenerated_when_missing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mcp-token");

        let first = load_or_create_token_at(&path).expect("create token");
        assert!(first.len() >= 32);
        let second = load_or_create_token_at(&path).expect("reload token");
        assert_eq!(first, second);

        std::fs::remove_file(&path).expect("remove token");
        let regenerated = load_or_create_token_at(&path).expect("regenerate token");
        assert!(regenerated.len() >= 32);
        assert_ne!(first, regenerated);
    }

    #[cfg(unix)]
    #[test]
    fn token_and_state_files_are_created_with_0600_mode() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("tempdir");
        let tok_path = dir.path().join("mcp-token");
        let token = load_or_create_token_at(&tok_path).expect("create token");
        let tok_mode = std::fs::metadata(&tok_path)
            .expect("stat token")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(tok_mode, 0o600);

        let st_path = dir.path().join("mcp-state.json");
        let status = McpStatus {
            running: true,
            port: Some(3179),
            read_only: false,
            url: Some(crate::protocol::mcp_url(3179, &token)),
        };
        write_state_at(&st_path, &status).expect("write state");
        let st_mode = std::fs::metadata(&st_path)
            .expect("stat state")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(st_mode, 0o600);

        let debug_str = format!("{status:?}");
        assert!(!debug_str.contains(&token));
        let start_res = crate::protocol::McpStartResult {
            port: 3179,
            url: crate::protocol::mcp_url(3179, &token),
            read_only: false,
        };
        assert!(!format!("{start_res:?}").contains(&token));
    }
}
