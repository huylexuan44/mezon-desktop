#[cfg(unix)]
use crate::instance::SingleInstance;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::Arc;

pub const APP_NOT_RUNNING_MSG: &str =
    "Mezon app is not running. Open the Mezon desktop app, then retry this command.";

pub fn control_server_enabled() -> bool {
    std::env::var("MEZON_CONTROL_SERVER")
        .ok()
        .map(|value| {
            let value = value.trim().to_ascii_lowercase();
            !matches!(value.as_str(), "0" | "false" | "off" | "no")
        })
        .unwrap_or(true)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlRequest {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlResponse {
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ControlResponse {
    pub fn ok(id: u64, result: Value) -> Self {
        Self {
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: u64, error: impl Into<String>) -> Self {
        Self {
            id,
            result: None,
            error: Some(error.into()),
        }
    }
}

pub type ControlHandler = Arc<dyn Fn(ControlRequest) -> ControlResponse + Send + Sync>;

pub struct ControlClient;

impl ControlClient {
    pub fn request(method: &str, params: Value) -> anyhow::Result<Value> {
        let request = ControlRequest {
            id: 1,
            method: method.to_string(),
            params,
        };
        let response = Self::send(request)?;
        if let Some(error) = response.error {
            anyhow::bail!(error);
        }
        response
            .result
            .ok_or_else(|| anyhow::anyhow!("Control response missing result"))
    }

    fn send(request: ControlRequest) -> anyhow::Result<ControlResponse> {
        #[cfg(unix)]
        return Self::send_unix(request);

        #[cfg(windows)]
        return Self::send_windows(request);

        #[cfg(not(any(unix, windows)))]
        {
            let _ = request;
            anyhow::bail!(APP_NOT_RUNNING_MSG)
        }
    }

    #[cfg(unix)]
    fn send_unix(request: ControlRequest) -> anyhow::Result<ControlResponse> {
        use std::os::unix::net::UnixStream;

        let mut last_error = None;
        for path in control_socket_paths() {
            if let Err(e) = verify_client_socket_path(&path) {
                last_error = Some(e);
                continue;
            }
            match UnixStream::connect(&path) {
                Ok(stream) => return Self::exchange(stream, request),
                Err(e) => last_error = Some(e),
            }
        }
        let error = last_error
            .map(|e| e.to_string())
            .unwrap_or_else(|| "No control socket path".to_string());
        anyhow::bail!("{APP_NOT_RUNNING_MSG} ({error})")
    }

    #[cfg(windows)]
    fn send_windows(request: ControlRequest) -> anyhow::Result<ControlResponse> {
        use std::fs::OpenOptions;
        use std::os::windows::io::AsRawHandle as _;

        let pipe_name = crate::win_pipe::pipe_name(CONTROL_PIPE_BASE)
            .map_err(|e| anyhow::anyhow!("{APP_NOT_RUNNING_MSG} ({e})"))?;
        let mut pipe = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&pipe_name)
            .map_err(|_| anyhow::anyhow!(APP_NOT_RUNNING_MSG))?;
        let handle = windows::Win32::Foundation::HANDLE(pipe.as_raw_handle());
        crate::win_pipe::ensure_server_is_current_user(handle)
            .map_err(|e| anyhow::anyhow!("{APP_NOT_RUNNING_MSG} ({e})"))?;
        Self::exchange(&mut pipe, request)
    }

    fn exchange(
        mut stream: impl Read + Write,
        request: ControlRequest,
    ) -> anyhow::Result<ControlResponse> {
        let payload = serde_json::to_string(&request)?;
        writeln!(stream, "{payload}")?;
        stream.flush()?;

        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if line.trim().is_empty() {
            anyhow::bail!("Empty control response");
        }
        Ok(serde_json::from_str(line.trim())?)
    }
}

pub struct ControlServer {
    handler: ControlHandler,
    #[cfg(unix)]
    _socket_path: Option<std::path::PathBuf>,
    #[cfg(unix)]
    listener: Option<std::os::unix::net::UnixListener>,
    #[cfg(windows)]
    stop_tx: Option<std::sync::mpsc::Sender<()>>,
}

impl ControlServer {
    pub fn bind(handler: ControlHandler) -> anyhow::Result<Self> {
        #[cfg(unix)]
        return Self::bind_unix(handler);

        #[cfg(windows)]
        return Self::bind_windows(handler);

        #[cfg(not(any(unix, windows)))]
        {
            let _ = handler;
            Ok(Self {})
        }
    }

    #[cfg(unix)]
    fn bind_unix(handler: ControlHandler) -> anyhow::Result<Self> {
        use std::os::unix::net::UnixStream;

        let mut last_error = None;
        for path in control_socket_paths() {
            if let Some(parent) = path.parent()
                && let Err(e) = create_secure_socket_dir(parent)
            {
                last_error = Some(e);
                continue;
            }
            match std::fs::symlink_metadata(&path) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        last_error = Some(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            format!("socket path is a symlink: {}", path.display()),
                        ));
                        continue;
                    }
                    if let Err(e) = check_metadata_owned_by_uid(&meta, current_euid(), &path) {
                        last_error = Some(e);
                        continue;
                    }
                    match UnixStream::connect(&path) {
                        Ok(_) => {
                            tracing::debug!("Control socket already in use at {}", path.display());
                            last_error = Some(std::io::Error::new(
                                std::io::ErrorKind::AddrInUse,
                                format!("Control socket already in use at {}", path.display()),
                            ));
                            continue;
                        }
                        Err(_) => {
                            let _ = std::fs::remove_file(&path);
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    last_error = Some(e);
                    continue;
                }
            }
            match std::os::unix::net::UnixListener::bind(&path) {
                Ok(listener) => {
                    if let Err(e) = set_socket_permissions_0600(&path) {
                        last_error = Some(e);
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                    tracing::debug!("Control server listening at {}", path.display());
                    return Ok(Self {
                        handler,
                        _socket_path: Some(path),
                        listener: Some(listener),
                    });
                }
                Err(e) => last_error = Some(e),
            }
        }
        Err(last_error
            .unwrap_or_else(|| std::io::Error::other("No control socket path"))
            .into())
    }

    #[cfg(windows)]
    fn bind_windows(handler: ControlHandler) -> anyhow::Result<Self> {
        let pipe_name = crate::win_pipe::pipe_name(CONTROL_PIPE_BASE)?;
        let security = crate::win_pipe::OwnerOnlySecurity::for_current_user()?;
        let (stop_tx, stop_rx) = std::sync::mpsc::channel();
        let handler_for_thread = handler.clone();
        std::thread::Builder::new()
            .name("mezon-control-server".into())
            .spawn(move || {
                Self::windows_server_loop(pipe_name, security, handler_for_thread, stop_rx)
            })
            .map_err(|e| anyhow::anyhow!("Failed to spawn control server thread: {e}"))?;
        Ok(Self {
            handler,
            stop_tx: Some(stop_tx),
        })
    }

    pub fn run_in_background(&self) {
        #[cfg(unix)]
        self.run_unix_background();

        #[cfg(windows)]
        {
            let _ = self;
        }

        #[cfg(not(any(unix, windows)))]
        {
            let _ = self;
        }
    }

    #[cfg(unix)]
    fn run_unix_background(&self) {
        let Some(listener) = self
            .listener
            .as_ref()
            .and_then(|listener| listener.try_clone().ok())
        else {
            return;
        };
        let handler = self.handler.clone();
        std::thread::Builder::new()
            .name("mezon-control-server".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    match stream {
                        Ok(stream) => {
                            let handler = handler.clone();
                            std::thread::spawn(move || {
                                if let Err(e) = Self::serve_connection(stream, handler) {
                                    tracing::debug!("Control connection error: {e}");
                                }
                            });
                        }
                        Err(e) => {
                            tracing::warn!("Control accept error: {e}");
                            std::thread::sleep(std::time::Duration::from_millis(100));
                        }
                    }
                }
            })
            .map_err(|e| tracing::error!("Failed to spawn control server thread: {e}"))
            .ok();
    }

    #[cfg(unix)]
    fn serve_connection(
        stream: std::os::unix::net::UnixStream,
        handler: ControlHandler,
    ) -> anyhow::Result<()> {
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut writer = stream;
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if line.trim().is_empty() {
            return Ok(());
        }
        let request: ControlRequest = serde_json::from_str(line.trim())?;
        let response = handler(request);
        let payload = serde_json::to_string(&response)?;
        writeln!(writer, "{payload}")?;
        writer.flush()?;
        Ok(())
    }

    #[cfg(windows)]
    fn windows_server_loop(
        pipe_name: String,
        security: crate::win_pipe::OwnerOnlySecurity,
        handler: ControlHandler,
        stop_rx: std::sync::mpsc::Receiver<()>,
    ) {
        use std::time::Duration;
        use windows::Win32::Foundation::{ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE};
        use windows::Win32::Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX,
        };
        use windows::Win32::System::Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
            PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
        };

        let pipe_name: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();

        loop {
            if stop_rx.try_recv().is_ok() {
                break;
            }

            let sa = security.security_attributes();
            let handle = unsafe {
                CreateNamedPipeW(
                    windows::core::PCWSTR(pipe_name.as_ptr()),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    PIPE_UNLIMITED_INSTANCES,
                    65536,
                    65536,
                    0,
                    Some(&sa),
                )
            };

            if handle == INVALID_HANDLE_VALUE {
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }

            let connected = match unsafe { ConnectNamedPipe(handle, None) } {
                Ok(()) => true,
                Err(e) => e.code() == ERROR_PIPE_CONNECTED.to_hresult(),
            };

            if connected {
                let raw = handle.0 as usize;
                let handler = handler.clone();
                std::thread::spawn(move || {
                    let h = windows::Win32::Foundation::HANDLE(raw as *mut std::ffi::c_void);
                    if let Err(e) = Self::serve_windows_handle(h, handler) {
                        tracing::debug!("Windows control connection error: {e}");
                    }
                    unsafe {
                        let _ = DisconnectNamedPipe(h);
                        let _ = windows::Win32::Foundation::CloseHandle(h);
                    }
                });
            } else {
                unsafe {
                    let _ = windows::Win32::Foundation::CloseHandle(handle);
                }
            }
        }
    }

    #[cfg(windows)]
    fn serve_windows_handle(
        handle: windows::Win32::Foundation::HANDLE,
        handler: ControlHandler,
    ) -> anyhow::Result<()> {
        use windows::Win32::Storage::FileSystem::ReadFile;
        use windows::Win32::Storage::FileSystem::WriteFile;

        let mut buf = [0u8; 65536];
        let mut bytes_read = 0u32;
        let ok = unsafe { ReadFile(handle, Some(&mut buf), Some(&mut bytes_read), None).is_ok() };
        if !ok || bytes_read == 0 {
            return Ok(());
        }
        let line = std::str::from_utf8(&buf[..bytes_read as usize])?.trim();
        if line.is_empty() {
            return Ok(());
        }
        let request: ControlRequest = serde_json::from_str(line)?;
        let response = handler(request);
        let payload = format!("{}\n", serde_json::to_string(&response)?);
        let payload = payload.as_bytes();
        let mut bytes_written = 0u32;
        unsafe {
            WriteFile(handle, Some(payload), Some(&mut bytes_written), None)?;
        }
        Ok(())
    }
}

#[cfg(windows)]
const CONTROL_PIPE_BASE: &str = "mezon-control";

#[cfg(unix)]
pub fn control_socket_paths() -> Vec<std::path::PathBuf> {
    let user = std::env::var("USER")
        .ok()
        .filter(|user| !user.is_empty())
        .unwrap_or_else(|| "user".to_owned());

    control_socket_paths_for(
        std::env::var("MEZON_CONTROL_SOCKET").ok().as_deref(),
        dirs::runtime_dir().as_deref(),
        &std::env::temp_dir(),
        &user,
    )
}

#[cfg(unix)]
fn control_socket_paths_for(
    override_path: Option<&str>,
    runtime_dir: Option<&std::path::Path>,
    tmp: &std::path::Path,
    user: &str,
) -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();

    // An explicit override is the caller's business: hand it back untouched and
    // let `bind` report whatever is wrong with it.
    if let Some(override_path) = override_path.filter(|path| !path.is_empty()) {
        let override_path = std::path::PathBuf::from(override_path);
        if override_path.is_absolute() {
            paths.push(override_path);
        }
    }

    let mut derived = Vec::new();
    if let Some(runtime_dir) = runtime_dir {
        derived.push(runtime_dir.join("mezon-ctl.sock"));
    }
    derived.push(
        tmp.join(format!("mezon-desktop-{user}"))
            .join("mezon-ctl.sock"),
    );

    // Same `sun_path` cap as the single-instance socket: a sandboxed build runs
    // with a container `$TMPDIR`, and a long login name pushes the readable
    // path above past the limit — which would leave MCP silently unavailable.
    // Keep a fixed-width per-user directory that fits, still 0700 via
    // `create_secure_socket_dir`. The file name is shortened too: both halves
    // count against the same 103 bytes.
    derived.push(
        tmp.join(format!(
            "mezon-{:08x}",
            SingleInstance::user_digest(user) as u32
        ))
        .join("ctl.sock"),
    );
    derived.retain(|path| path.as_os_str().len() <= SingleInstance::MAX_SOCKET_PATH);

    paths.extend(derived);
    paths
}

#[cfg(unix)]
pub(crate) fn current_euid() -> u32 {
    unsafe { libc::geteuid() }
}

#[cfg(unix)]
pub(crate) fn check_metadata_owned_by_uid(
    metadata: &std::fs::Metadata,
    expected_uid: u32,
    path: &std::path::Path,
) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt as _;
    if metadata.uid() != expected_uid {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("path is not owned by current user: {}", path.display()),
        ));
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn check_current_user_owned(path: &std::path::Path) -> std::io::Result<()> {
    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("path is a symlink: {}", path.display()),
        ));
    }
    check_metadata_owned_by_uid(&metadata, current_euid(), path)
}

#[cfg(unix)]
fn verify_secure_dir_metadata(
    metadata: &std::fs::Metadata,
    expected_uid: u32,
    path: &std::path::Path,
) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("socket dir is not a real directory: {}", path.display()),
        ));
    }
    check_metadata_owned_by_uid(metadata, expected_uid, path)?;
    if (metadata.permissions().mode() & 0o077) != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "socket dir has unsafe permissions ({:04o}): {}",
                metadata.permissions().mode() & 0o777,
                path.display()
            ),
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn repair_and_verify_secure_dir(
    metadata: &std::fs::Metadata,
    expected_uid: u32,
    path: &std::path::Path,
) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("socket dir is not a real directory: {}", path.display()),
        ));
    }
    check_metadata_owned_by_uid(metadata, expected_uid, path)?;
    if (metadata.permissions().mode() & 0o077) != 0 {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
        let refreshed = std::fs::symlink_metadata(path)?;
        return verify_secure_dir_metadata(&refreshed, expected_uid, path);
    }
    Ok(())
}

#[cfg(unix)]
fn verify_client_socket_metadata(
    parent_meta: &std::fs::Metadata,
    parent_path: &std::path::Path,
    socket_meta: &std::fs::Metadata,
    socket_path: &std::path::Path,
    expected_uid: u32,
) -> std::io::Result<()> {
    verify_secure_dir_metadata(parent_meta, expected_uid, parent_path)?;
    if socket_meta.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("socket path is a symlink: {}", socket_path.display()),
        ));
    }
    check_metadata_owned_by_uid(socket_meta, expected_uid, socket_path)?;
    Ok(())
}

#[cfg(unix)]
fn verify_client_socket_path(path: &std::path::Path) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("socket path has no parent directory: {}", path.display()),
        )
    })?;
    let parent_meta = std::fs::symlink_metadata(parent)?;
    let socket_meta = std::fs::symlink_metadata(path)?;
    verify_client_socket_metadata(&parent_meta, parent, &socket_meta, path, current_euid())
}

#[cfg(unix)]
pub(crate) fn create_secure_socket_dir(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;

    match std::fs::symlink_metadata(path) {
        Ok(metadata) => repair_and_verify_secure_dir(&metadata, current_euid(), path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            match std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(path)
            {
                Ok(()) => {}
                Err(create_err) if create_err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(create_err) => return Err(create_err),
            }
            let metadata = std::fs::symlink_metadata(path)?;
            repair_and_verify_secure_dir(&metadata, current_euid(), path)
        }
        Err(e) => Err(e),
    }
}

#[cfg(unix)]
pub(crate) fn set_socket_permissions_0600(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

#[cfg(all(test, unix))]
mod tests {
    use super::control_socket_paths_for;
    use crate::instance::SingleInstance;
    use std::path::PathBuf;

    /// The container `$TMPDIR` a sandboxed macOS build actually runs with.
    fn container_tmp(user: &str) -> PathBuf {
        PathBuf::from(format!(
            "/Users/{user}/Library/Containers/app.mezon.ai/Data/tmp"
        ))
    }

    #[test]
    fn derived_candidates_always_fit_sun_path() {
        for len in 1..=30 {
            let user = "u".repeat(len);
            let paths = control_socket_paths_for(None, None, &container_tmp(&user), &user);
            assert!(
                !paths.is_empty(),
                "no candidate for a {len}-char login name"
            );
            for path in paths {
                assert!(
                    path.as_os_str().len() <= SingleInstance::MAX_SOCKET_PATH,
                    "{} is {} bytes",
                    path.display(),
                    path.as_os_str().len()
                );
            }
        }
    }

    /// A long login name inside a sandbox container pushed the readable path
    /// past `sun_path`, which used to leave MCP with nothing to bind.
    #[test]
    fn long_user_in_sandbox_container_still_has_a_candidate() {
        let user = "hoangphuongnguyen";
        let tmp = container_tmp(user);

        let readable = tmp
            .join(format!("mezon-desktop-{user}"))
            .join("mezon-ctl.sock");
        assert!(readable.as_os_str().len() > SingleInstance::MAX_SOCKET_PATH);

        let paths = control_socket_paths_for(None, None, &tmp, user);
        assert!(!paths.is_empty());
        assert!(!paths.contains(&readable));
    }

    /// The length filter applies to what we derive, never to what the caller
    /// asked for explicitly.
    #[test]
    fn explicit_override_is_never_filtered() {
        let long = format!("/tmp/{}/mezon-ctl.sock", "d".repeat(120));
        let paths = control_socket_paths_for(Some(&long), None, &container_tmp("ngoc"), "ngoc");
        assert_eq!(paths.first(), Some(&PathBuf::from(&long)));
    }

    #[test]
    fn relative_override_is_ignored() {
        let paths = control_socket_paths_for(
            Some("relative/mezon-ctl.sock"),
            None,
            &container_tmp("ngoc"),
            "ngoc",
        );
        assert!(paths.iter().all(|path| path.is_absolute()));
    }

    #[test]
    fn client_socket_metadata_check_enforces_owner_permissions_and_non_symlinks() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::os::unix::net::UnixListener;

        let base = tempfile::tempdir().expect("tempdir");
        let dir = base.path().join("ctl-dir");
        std::fs::create_dir(&dir).expect("create dir");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("chmod 0700");

        let sock = dir.join("ctl.sock");
        let _listener = UnixListener::bind(&sock).expect("bind socket");

        let dir_meta = std::fs::symlink_metadata(&dir).expect("stat dir");
        let sock_meta = std::fs::symlink_metadata(&sock).expect("stat socket");
        let uid = super::current_euid();

        super::verify_client_socket_metadata(&dir_meta, &dir, &sock_meta, &sock, uid)
            .expect("0700 dir and owned socket must be accepted");

        let wrong_uid_err = super::verify_client_socket_metadata(
            &dir_meta,
            &dir,
            &sock_meta,
            &sock,
            uid.wrapping_add(1),
        )
        .expect_err("different uid must be rejected");
        assert_eq!(wrong_uid_err.kind(), std::io::ErrorKind::PermissionDenied);

        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("chmod 0755");
        let wide_dir_meta = std::fs::symlink_metadata(&dir).expect("stat wide dir");
        let wide_dir_err =
            super::verify_client_socket_metadata(&wide_dir_meta, &dir, &sock_meta, &sock, uid)
                .expect_err("0755 parent dir must be rejected");
        assert_eq!(wide_dir_err.kind(), std::io::ErrorKind::PermissionDenied);

        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("chmod 0700");
        let link_dir = base.path().join("link-dir");
        std::os::unix::fs::symlink(&dir, &link_dir).expect("symlink dir");
        let link_dir_meta = std::fs::symlink_metadata(&link_dir).expect("stat symlink dir");
        let link_dir_err =
            super::verify_client_socket_metadata(&link_dir_meta, &link_dir, &sock_meta, &sock, uid)
                .expect_err("symlink parent dir must be rejected");
        assert_eq!(link_dir_err.kind(), std::io::ErrorKind::PermissionDenied);

        let link_sock = dir.join("link.sock");
        std::os::unix::fs::symlink(&sock, &link_sock).expect("symlink socket");
        let link_sock_meta = std::fs::symlink_metadata(&link_sock).expect("stat symlink socket");
        let link_sock_err =
            super::verify_client_socket_metadata(&dir_meta, &dir, &link_sock_meta, &link_sock, uid)
                .expect_err("symlink socket must be rejected");
        assert_eq!(link_sock_err.kind(), std::io::ErrorKind::PermissionDenied);
    }
}
