//! Where a Rex server on this machine listens.
use std::path::PathBuf;

/// An explicit Rex endpoint from the environment, ignoring a blank value.
pub fn env_endpoint() -> Option<String> {
    std::env::var("REX_SERVER")
        .ok()
        .filter(|s| !s.trim().is_empty())
}

/// The endpoint of this user's own server: nonblank `REX_SERVER`, else the socket or named
/// pipe the Rex server makes by default on this platform.
///
/// | Platform | Socket / Pipe |
/// | --- | --- |
/// | Linux and other Unix | `$XDG_RUNTIME_DIR/rex/server.sock`, else `/run/user/<uid>/rex/server.sock` |
/// | macOS | `~/Library/Application Support/rex/server.sock` |
/// | Windows | `npipe:////./pipe/rex-<SID>` |
pub fn default_endpoint() -> String {
    env_endpoint().unwrap_or_else(default_socket_endpoint)
}

pub fn default_socket_endpoint() -> String {
    #[cfg(windows)]
    {
        if let Some(sid) = current_user_sid() {
            return format!("npipe:////./pipe/rex-{sid}");
        }
    }
    format!("unix://{}", default_socket().display())
}

/// Convert a `npipe://` endpoint (such as `npipe:////./pipe/rex-<SID>`) into a Windows named
/// pipe path (`\\.\pipe\rex-<SID>`).
pub fn parse_named_pipe_path(endpoint: &str) -> Option<String> {
    let rest = endpoint.strip_prefix("npipe://")?;
    let path = rest.replace('/', "\\");
    let suffix = path
        .strip_prefix(r"\\.\pipe\")
        .or_else(|| path.strip_prefix(r"\\?\pipe\"))?;
    if suffix.is_empty() || suffix.chars().any(char::is_control) {
        return None;
    }
    Some(path)
}

#[cfg(windows)]
fn current_user_sid() -> Option<String> {
    use std::ffi::c_void;
    use std::ptr::null_mut;

    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_USER_CLASS: u32 = 1;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

    #[repr(C)]
    struct SidAndAttributes {
        sid: *mut c_void,
        attributes: u32,
    }

    #[repr(C)]
    struct TokenUser {
        user: SidAndAttributes,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn CloseHandle(object: *mut c_void) -> i32;
        fn GetLastError() -> u32;
        fn LocalFree(mem: *mut c_void) -> *mut c_void;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(
            process_handle: *mut c_void,
            desired_access: u32,
            token_handle: *mut *mut c_void,
        ) -> i32;
        fn GetTokenInformation(
            token_handle: *mut c_void,
            token_information_class: u32,
            token_information: *mut c_void,
            token_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
        fn ConvertSidToStringSidW(sid: *mut c_void, string_sid: *mut *mut u16) -> i32;
    }

    unsafe {
        let mut token: *mut c_void = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut needed: u32 = 0;
        GetTokenInformation(token, TOKEN_USER_CLASS, null_mut(), 0, &mut needed);
        if needed == 0 || GetLastError() != ERROR_INSUFFICIENT_BUFFER {
            CloseHandle(token);
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        let ok = GetTokenInformation(
            token,
            TOKEN_USER_CLASS,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        );
        CloseHandle(token);
        if ok == 0 {
            return None;
        }
        let token_user = &*(buf.as_ptr().cast::<TokenUser>());
        let mut wide: *mut u16 = null_mut();
        if ConvertSidToStringSidW(token_user.user.sid, &mut wide) == 0 || wide.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *wide.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(wide, len);
        let sid = String::from_utf16_lossy(slice);
        LocalFree(wide.cast());
        (!sid.is_empty()).then_some(sid)
    }
}

/// The socket of this user's own server on Unix, whatever `REX_SERVER` says: the one a
/// probe that creates sessions must never be pointed at. A placeholder on Windows.
pub fn default_socket() -> PathBuf {
    #[cfg(windows)]
    {
        // A local Windows Rex server listens on a named pipe (W8). Keep a valid endpoint
        // for the default Local host until there is a pipe transport, and refuse at connect.
        // It is saved in workspace.json as it is: when the pipe transport arrives, a saved
        // Local host with exactly this endpoint is the one to point at the pipe.
        PathBuf::from("/rex/server.sock")
    }
    #[cfg(unix)]
    {
        let folder = if cfg!(target_os = "macos") {
            super::dirs::home().join("Library/Application Support")
        } else {
            super::dirs::xdg_runtime().unwrap_or_else(|| {
                PathBuf::from(format!("/run/user/{}", super::process::user_id()))
            })
        };
        folder.join("rex/server.sock")
    }
}

/// Open a local Unix socket, or explain why this platform cannot attach to it.
pub async fn connect(path: &std::path::Path) -> anyhow::Result<Box<dyn crate::transport::Io>> {
    #[cfg(unix)]
    {
        Ok(Box::new(tokio::net::UnixStream::connect(path).await?))
    }
    #[cfg(windows)]
    {
        let _ = path;
        anyhow::bail!("Unix sockets are not available on Windows yet; add an https:// host")
    }
}

/// Open a local Windows named pipe (`npipe:////./pipe/...`).
pub async fn connect_named_pipe(endpoint: &str) -> anyhow::Result<Box<dyn crate::transport::Io>> {
    #[cfg(windows)]
    {
        const ERROR_PIPE_BUSY: i32 = 231;
        let pipe_path = parse_named_pipe_path(endpoint)
            .ok_or_else(|| anyhow::anyhow!("invalid Windows named pipe endpoint: {endpoint}"))?;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            match tokio::net::windows::named_pipe::ClientOptions::new().open(&pipe_path) {
                Ok(client) => return Ok(Box::new(client)),
                Err(err)
                    if err.raw_os_error() == Some(ERROR_PIPE_BUSY)
                        && tokio::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                Err(err) => return Err(err.into()),
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = endpoint;
        anyhow::bail!("Windows named pipes are only available on Windows")
    }
}

/// Whether this client may reach saved tailnet hosts through the local Rex server's
/// `/api/tailnet/dial` route. It needs the server's own Unix socket, so it is off where there
/// is none yet.
pub const TAILNET_RELAY: bool = cfg!(unix);

/// Operating system family for platform-specific path tables (such as SSH agent discovery).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostOs {
    Linux,
    MacOs,
    Windows,
}

pub const HOST_OS: HostOs = if cfg!(target_os = "macos") {
    HostOs::MacOs
} else if cfg!(windows) {
    HostOs::Windows
} else {
    HostOs::Linux
};

/// Whether `ssh://` hosts and SSH agent selection are available on this platform.
pub const SSH_AVAILABLE: bool = !cfg!(windows);

pub fn ssh_available() -> bool {
    SSH_AVAILABLE
}

/// SSH forwards to a local Unix socket. Refuse before discovering or starting anything.
pub fn require_ssh() -> anyhow::Result<()> {
    if !SSH_AVAILABLE {
        anyhow::bail!("ssh:// hosts are not available on Windows yet");
    }
    Ok(())
}

/// A synchronous byte stream to a local Unix socket.
pub trait ReadWrite: std::io::Read + std::io::Write {}
impl<T: std::io::Read + std::io::Write> ReadWrite for T {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnixSocketError {
    NotFound,
    NotSocket,
    WrongType,
    Refused,
    PermissionDenied,
    TimedOut,
    Unavailable(&'static str),
    Other(String),
}

#[cfg(unix)]
fn classify_unix_connect_error(error: std::io::Error) -> UnixSocketError {
    use std::io::ErrorKind;
    // EPROTOTYPE occurs both on live non-stream (SOCK_DGRAM) Unix sockets and on some
    // macOS/BSD socket teardown races, so report it separately from a missing listener.
    if error.raw_os_error() == Some(libc::EPROTOTYPE) {
        return UnixSocketError::WrongType;
    }
    if error.raw_os_error() == Some(libc::ENOTSOCK) {
        return UnixSocketError::NotSocket;
    }
    // macOS/BSD XNU can return ECONNRESET, ECONNABORTED, EPIPE, or ENOTCONN when
    // connecting to a stale or just-closed Unix domain socket.
    match error.kind() {
        ErrorKind::NotFound => UnixSocketError::NotFound,
        ErrorKind::ConnectionRefused
        | ErrorKind::ConnectionReset
        | ErrorKind::ConnectionAborted
        | ErrorKind::BrokenPipe
        | ErrorKind::NotConnected => UnixSocketError::Refused,
        ErrorKind::PermissionDenied => UnixSocketError::PermissionDenied,
        ErrorKind::TimedOut | ErrorKind::WouldBlock => UnixSocketError::TimedOut,
        _ => UnixSocketError::Other(error.to_string()),
    }
}

/// Connect to a local Unix domain socket with bounded read/write timeouts and run `f`.
pub fn with_unix_socket<T>(
    path: &std::path::Path,
    timeout: std::time::Duration,
    f: impl FnOnce(&mut dyn ReadWrite) -> T,
) -> Result<T, UnixSocketError> {
    #[cfg(unix)]
    {
        use std::{io::ErrorKind, os::unix::fs::FileTypeExt};
        let meta = std::fs::metadata(path).map_err(|error| match error.kind() {
            ErrorKind::NotFound => UnixSocketError::NotFound,
            ErrorKind::PermissionDenied => UnixSocketError::PermissionDenied,
            _ => UnixSocketError::Other(error.to_string()),
        })?;
        if !meta.file_type().is_socket() {
            return Err(UnixSocketError::NotSocket);
        }
        let mut stream =
            std::os::unix::net::UnixStream::connect(path).map_err(classify_unix_connect_error)?;
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));
        Ok(f(&mut stream))
    }
    #[cfg(windows)]
    {
        let _ = (path, timeout, f);
        Err(UnixSocketError::Unavailable(
            "SSH agents are not available on Windows yet",
        ))
    }
}

/// Keep the tunnel folder private and remove only dead processes' old socket folders.
pub async fn prepare_tunnel_directory(parent: &std::path::Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use anyhow::Context;
        // Every process's folder, then this one's: each ours alone, or no tunnel.
        for directory in [parent.parent().unwrap_or(parent), parent] {
            super::dirs::private(directory).with_context(|| {
                format!(
                    "{} is not a private folder for the tunnel",
                    directory.display()
                )
            })?;
        }
        if let Some(all) = parent.parent() {
            sweep_stale_tunnels(all);
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        let _ = parent;
        require_ssh()
    }
}

/// Remove the socket directories of processes that are gone, which a crash or a kill leaves
/// behind. Only `ssh-<pid>` directories whose process no longer exists are touched.
#[cfg(unix)]
fn sweep_stale_tunnels(directory: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|n| n.strip_prefix("ssh-"))
            .and_then(|p| p.parse::<u32>().ok())
        else {
            continue;
        };
        if pid != std::process::id() && !crate::platform::process::exists(pid) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[tokio::test]
    async fn unsupported_transports_explain_how_to_connect() {
        let error =
            crate::transport::socket("unix:///rex/server.sock", "/api/control", "rex.json.v1")
                .await
                .err()
                .unwrap();
        assert_eq!(
            error.to_string(),
            "Unix sockets are not available on Windows yet; add an https:// host"
        );
        let error = crate::ssh::Tunnel::for_endpoint("ssh://example.com")
            .await
            .err()
            .unwrap();
        assert_eq!(
            error.to_string(),
            "ssh:// hosts are not available on Windows yet"
        );
        assert!(
            crate::ssh::Tunnel::for_endpoint("https://example.com")
                .await
                .unwrap()
                .is_none()
        );
        let endpoint = default_endpoint();
        crate::settings::validate_host("Local", &endpoint).unwrap();
        if let Ok(env) = std::env::var("REX_SERVER")
            && !env.trim().is_empty()
        {
            assert_eq!(endpoint, env);
        } else {
            let sid = current_user_sid().expect("current user SID");
            assert_eq!(endpoint, format!("npipe:////./pipe/rex-{sid}"));
        }
        assert_eq!(
            parse_named_pipe_path("npipe:////./pipe/rex-S-1-5-21-1-2-3-1001").as_deref(),
            Some(r"\\.\pipe\rex-S-1-5-21-1-2-3-1001")
        );
        assert_eq!(parse_named_pipe_path("npipe:////./pipe/"), None);
        assert_eq!(parse_named_pipe_path("unix:///rex/server.sock"), None);
    }

    #[cfg(unix)]
    #[test]
    fn stale_tunnel_directories_of_gone_processes_are_swept() {
        let root = std::env::temp_dir().join(format!("rex-sweep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // Linux pids never exceed 4194304, so this process is gone.
        let gone = root.join("ssh-4194305");
        let own = root.join(format!("ssh-{}", std::process::id()));
        let other = root.join("notes");
        for d in [&gone, &own, &other] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("x.sock"), b"").unwrap();
        }
        sweep_stale_tunnels(&root);
        assert!(!gone.exists(), "a gone process's directory is removed");
        assert!(own.exists(), "this process's directory stays");
        assert!(other.exists(), "anything else is left alone");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn unix_connect_errors_classify_stale_and_closed_sockets_as_refused() {
        use std::io::{Error, ErrorKind};

        for kind in [
            ErrorKind::ConnectionRefused,
            ErrorKind::ConnectionReset,
            ErrorKind::ConnectionAborted,
            ErrorKind::BrokenPipe,
            ErrorKind::NotConnected,
        ] {
            assert_eq!(
                classify_unix_connect_error(Error::from(kind)),
                UnixSocketError::Refused,
                "expected {kind:?} to classify as Refused"
            );
        }
        assert_eq!(
            classify_unix_connect_error(Error::from_raw_os_error(libc::EPROTOTYPE)),
            UnixSocketError::WrongType
        );
        assert_eq!(
            classify_unix_connect_error(Error::from_raw_os_error(libc::ENOTSOCK)),
            UnixSocketError::NotSocket
        );
        assert_eq!(
            classify_unix_connect_error(Error::from(ErrorKind::NotFound)),
            UnixSocketError::NotFound
        );
        assert_eq!(
            classify_unix_connect_error(Error::from(ErrorKind::PermissionDenied)),
            UnixSocketError::PermissionDenied
        );
        assert_eq!(
            classify_unix_connect_error(Error::from(ErrorKind::TimedOut)),
            UnixSocketError::TimedOut
        );
        assert_eq!(
            classify_unix_connect_error(Error::from(ErrorKind::WouldBlock)),
            UnixSocketError::TimedOut
        );
        assert!(matches!(
            classify_unix_connect_error(Error::from(ErrorKind::InvalidInput)),
            UnixSocketError::Other(_)
        ));
    }

    #[test]
    fn the_default_socket_is_where_this_platforms_server_listens() {
        let socket = default_socket();
        assert!(socket.ends_with("rex/server.sock"));
        if cfg!(target_os = "macos") {
            assert_eq!(
                socket,
                crate::platform::dirs::home().join("Library/Application Support/rex/server.sock")
            );
        } else if cfg!(unix) && std::env::var_os("XDG_RUNTIME_DIR").is_none() {
            assert!(socket.starts_with("/run/user"));
        }
    }
}
