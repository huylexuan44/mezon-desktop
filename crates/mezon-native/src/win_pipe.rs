#[cfg(windows)]
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, HANDLE, HLOCAL, LocalFree,
};
#[cfg(windows)]
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
#[cfg(windows)]
use windows::Win32::Security::{
    EqualSid, GetTokenInformation, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER, TokenUser,
};
#[cfg(windows)]
use windows::Win32::System::Pipes::GetNamedPipeServerProcessId;
#[cfg(windows)]
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
#[cfg(windows)]
use windows::core::{PCWSTR, PWSTR};

pub(crate) fn format_pipe_name(base: &str, sid: &str) -> String {
    format!(r"\\.\pipe\{base}-{sid}")
}

pub(crate) fn owner_only_sddl(sid: &str) -> String {
    format!("D:P(A;;GA;;;{sid})(A;;GA;;;SY)")
}

#[cfg(windows)]
struct OwnedHandle(HANDLE);

#[cfg(windows)]
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
struct LocalGuard(HLOCAL);

#[cfg(windows)]
impl Drop for LocalGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = LocalFree(Some(self.0));
            }
        }
    }
}

#[cfg(windows)]
struct TokenUserBuffer(Vec<usize>);

#[cfg(windows)]
impl TokenUserBuffer {
    fn sid(&self) -> PSID {
        let user = unsafe { &*self.0.as_ptr().cast::<TOKEN_USER>() };
        user.User.Sid
    }
}

#[cfg(windows)]
fn open_process_token(process: HANDLE) -> anyhow::Result<OwnedHandle> {
    let mut token = HANDLE::default();
    unsafe {
        OpenProcessToken(process, TOKEN_QUERY, &mut token)
            .map_err(|e| anyhow::anyhow!("OpenProcessToken failed: {e}"))?;
    }
    Ok(OwnedHandle(token))
}

#[cfg(windows)]
fn token_user_buffer(token: HANDLE) -> anyhow::Result<TokenUserBuffer> {
    let mut needed = 0u32;
    let first = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut needed) };
    if let Err(err) = first
        && err.code() != ERROR_INSUFFICIENT_BUFFER.to_hresult()
    {
        return Err(anyhow::anyhow!("GetTokenInformation(size) failed: {err}"));
    }
    if (needed as usize) < std::mem::size_of::<TOKEN_USER>() {
        anyhow::bail!("GetTokenInformation returned invalid buffer size: {needed}");
    }
    let word_size = std::mem::size_of::<usize>();
    let words = (needed as usize).div_ceil(word_size);
    let mut buf = vec![0usize; words];
    let byte_len = u32::try_from(buf.len() * word_size)
        .map_err(|_| anyhow::anyhow!("TokenUser buffer size overflow"))?;
    let mut returned = 0u32;
    unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            byte_len,
            &mut returned,
        )
        .map_err(|e| anyhow::anyhow!("GetTokenInformation(TokenUser) failed: {e}"))?;
    }
    if (returned as usize) < std::mem::size_of::<TOKEN_USER>() {
        anyhow::bail!("GetTokenInformation returned truncated TokenUser");
    }
    let buffer = TokenUserBuffer(buf);
    if buffer.sid().is_invalid() {
        anyhow::bail!("TokenUser returned null SID");
    }
    Ok(buffer)
}

#[cfg(windows)]
pub(crate) fn current_user_sid() -> anyhow::Result<String> {
    let token = open_process_token(unsafe { GetCurrentProcess() })?;
    let user = token_user_buffer(token.0)?;
    let mut raw_sid = PWSTR::null();
    unsafe {
        ConvertSidToStringSidW(user.sid(), &mut raw_sid)
            .map_err(|e| anyhow::anyhow!("ConvertSidToStringSidW failed: {e}"))?;
    }
    if raw_sid.is_null() {
        anyhow::bail!("ConvertSidToStringSidW returned null pointer");
    }
    let _guard = LocalGuard(HLOCAL(raw_sid.0.cast()));
    let sid = unsafe { raw_sid.to_string() }
        .map_err(|e| anyhow::anyhow!("ConvertSidToStringSidW returned invalid UTF-16: {e}"))?;
    if sid.is_empty() {
        anyhow::bail!("ConvertSidToStringSidW returned empty SID");
    }
    Ok(sid)
}

#[cfg(windows)]
pub(crate) fn pipe_name(base: &str) -> anyhow::Result<String> {
    let sid = current_user_sid()?;
    Ok(format_pipe_name(base, &sid))
}

#[cfg(windows)]
pub(crate) struct OwnerOnlySecurity {
    sd: PSECURITY_DESCRIPTOR,
}

#[cfg(windows)]
unsafe impl Send for OwnerOnlySecurity {}

#[cfg(windows)]
impl OwnerOnlySecurity {
    pub(crate) fn for_current_user() -> anyhow::Result<Self> {
        let sid = current_user_sid()?;
        Self::for_sid(&sid)
    }

    fn for_sid(sid: &str) -> anyhow::Result<Self> {
        let sddl = owner_only_sddl(sid);
        let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(wide.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
            .map_err(|e| {
                anyhow::anyhow!("ConvertStringSecurityDescriptorToSecurityDescriptorW failed: {e}")
            })?;
        }
        if sd.is_invalid() {
            anyhow::bail!(
                "ConvertStringSecurityDescriptorToSecurityDescriptorW returned null descriptor"
            );
        }
        Ok(Self { sd })
    }

    pub(crate) fn security_attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.sd.0,
            bInheritHandle: false.into(),
        }
    }
}

#[cfg(windows)]
impl Drop for OwnerOnlySecurity {
    fn drop(&mut self) {
        if !self.sd.is_invalid() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.sd.0)));
            }
        }
    }
}

#[cfg(windows)]
pub(crate) fn ensure_server_is_current_user(handle: HANDLE) -> anyhow::Result<()> {
    let mut server_pid = 0u32;
    unsafe {
        GetNamedPipeServerProcessId(handle, &mut server_pid)
            .map_err(|e| anyhow::anyhow!("GetNamedPipeServerProcessId failed: {e}"))?;
    }
    let server_process = OwnedHandle(unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, server_pid)
            .map_err(|e| anyhow::anyhow!("OpenProcess({server_pid}) failed: {e}"))?
    });
    let server_token = open_process_token(server_process.0)?;
    let server_user = token_user_buffer(server_token.0)?;

    let current_token = open_process_token(unsafe { GetCurrentProcess() })?;
    let current_user = token_user_buffer(current_token.0)?;

    unsafe {
        EqualSid(server_user.sid(), current_user.sid())
            .map_err(|_| anyhow::anyhow!("named pipe server is not owned by the current user"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{format_pipe_name, owner_only_sddl};

    #[test]
    fn format_pipe_name_appends_sid() {
        assert_eq!(
            format_pipe_name("mezon-control", "S-1-5-21-100-200-300-1001"),
            r"\\.\pipe\mezon-control-S-1-5-21-100-200-300-1001"
        );
        assert_eq!(
            format_pipe_name("mezon-single-instance", "S-1-5-21-100-200-300-1002"),
            r"\\.\pipe\mezon-single-instance-S-1-5-21-100-200-300-1002"
        );
        assert_ne!(
            format_pipe_name("mezon-control", "S-1-5-21-100-200-300-1001"),
            format_pipe_name("mezon-control", "S-1-5-21-100-200-300-1002")
        );
    }

    #[test]
    fn owner_only_sddl_restricts_to_sid_and_system() {
        assert_eq!(
            owner_only_sddl("S-1-5-21-100-200-300-1001"),
            "D:P(A;;GA;;;S-1-5-21-100-200-300-1001)(A;;GA;;;SY)"
        );
    }
}
