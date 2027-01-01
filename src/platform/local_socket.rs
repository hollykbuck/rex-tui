//! Local listeners and connections used by Rex tunnel forwards: TCP everywhere, Unix sockets
//! on Unix only. A platform without Unix sockets refuses them with a message instead of
//! compiling a silent fallback.
use std::{
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    pin::Pin,
    task::{Context, Poll},
};
#[cfg(unix)]
use tokio::net::UnixListener;
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpListener,
};

/// One accepted or dialed local stream.
pub enum LocalStream {
    Tcp(tokio::net::TcpStream),
    #[cfg(unix)]
    Unix(tokio::net::UnixStream),
}

impl LocalStream {
    /// Reset a TCP connection instead of closing it politely, as an error on the tunnel stream
    /// does. On Unix sockets dropping already ends both directions.
    pub fn abort(self) {
        match self {
            Self::Tcp(stream) => {
                let _ = socket2::SockRef::from(&stream).set_linger(Some(std::time::Duration::ZERO));
                drop(stream);
            }
            #[cfg(unix)]
            Self::Unix(stream) => drop(stream),
        }
    }

    fn as_pin(&mut self) -> LocalPin<'_> {
        match self {
            Self::Tcp(stream) => LocalPin::Tcp(Pin::new(stream)),
            #[cfg(unix)]
            Self::Unix(stream) => LocalPin::Unix(Pin::new(stream)),
        }
    }
}

enum LocalPin<'a> {
    Tcp(Pin<&'a mut tokio::net::TcpStream>),
    #[cfg(unix)]
    Unix(Pin<&'a mut tokio::net::UnixStream>),
}

impl AsyncRead for LocalStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.as_mut().as_pin() {
            LocalPin::Tcp(stream) => stream.poll_read(cx, buf),
            #[cfg(unix)]
            LocalPin::Unix(stream) => stream.poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for LocalStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.as_mut().as_pin() {
            LocalPin::Tcp(stream) => stream.poll_write(cx, buf),
            #[cfg(unix)]
            LocalPin::Unix(stream) => stream.poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.as_mut().as_pin() {
            LocalPin::Tcp(stream) => stream.poll_flush(cx),
            #[cfg(unix)]
            LocalPin::Unix(stream) => stream.poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.as_mut().as_pin() {
            LocalPin::Tcp(stream) => stream.poll_shutdown(cx),
            #[cfg(unix)]
            LocalPin::Unix(stream) => stream.poll_shutdown(cx),
        }
    }
}

/// A local listener and, for a Unix socket, the path it owns and removes when dropped.
pub struct BoundLocal {
    listener: Listener,
    /// Address shown to people: `ip:port` or the socket path.
    pub display: String,
    cleanup: Option<PathBuf>,
}

enum Listener {
    Tcp(TcpListener),
    #[cfg(unix)]
    Unix(UnixListener),
}

impl BoundLocal {
    /// Wait for and accept one local connection.
    pub async fn accept(&self) -> io::Result<(LocalStream, String)> {
        match &self.listener {
            Listener::Tcp(listener) => {
                let (stream, peer) = listener.accept().await?;
                Ok((LocalStream::Tcp(stream), display_addr(peer)))
            }
            #[cfg(unix)]
            Listener::Unix(listener) => {
                let (stream, _) = listener.accept().await?;
                Ok((LocalStream::Unix(stream), String::new()))
            }
        }
    }
}

impl Drop for BoundLocal {
    fn drop(&mut self) {
        if let Some(path) = self.cleanup.take() {
            remove_owned_socket(&path);
        }
    }
}

/// Bind a local TCP listener. `*` means every IPv4 interface, matching `ssh -L`.
pub async fn bind_tcp(host: &str, port: u16) -> io::Result<BoundLocal> {
    let host = if host.trim() == "*" {
        "0.0.0.0"
    } else {
        host.trim()
    };
    let listener = TcpListener::bind((host, port)).await?;
    Ok(BoundLocal {
        display: display_addr(listener.local_addr()?),
        listener: Listener::Tcp(listener),
        cleanup: None,
    })
}

/// Bind a local Unix socket with mode 0600, replacing a stale socket that nothing listens on.
#[cfg(unix)]
pub async fn bind_unix(path: &Path) -> io::Result<BoundLocal> {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.file_type().is_socket() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} already exists and is not a socket", path.display()),
                ));
            }
            match std::os::unix::net::UnixStream::connect(path) {
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        format!("{} is already in use", path.display()),
                    ));
                }
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                    std::fs::remove_file(path)?;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(BoundLocal {
        listener: Listener::Unix(listener),
        display: path.display().to_string(),
        cleanup: Some(path.to_path_buf()),
    })
}

/// Refuse Unix sockets where this platform has none.
#[cfg(not(unix))]
pub async fn bind_unix(_path: &Path) -> io::Result<BoundLocal> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Unix sockets are not supported on this platform",
    ))
}

/// Connect to a local TCP target.
pub async fn connect_tcp(host: &str, port: u16) -> io::Result<LocalStream> {
    let host = if host.trim() == "*" {
        "0.0.0.0"
    } else {
        host.trim()
    };
    Ok(LocalStream::Tcp(
        tokio::net::TcpStream::connect((host, port)).await?,
    ))
}

/// Connect to a local Unix socket.
#[cfg(unix)]
pub async fn connect_unix(path: &Path) -> io::Result<LocalStream> {
    Ok(LocalStream::Unix(
        tokio::net::UnixStream::connect(path).await?,
    ))
}

/// Refuse Unix sockets where this platform has none.
#[cfg(not(unix))]
pub async fn connect_unix(_path: &Path) -> io::Result<LocalStream> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Unix sockets are not supported on this platform",
    ))
}

/// Expand `~/` against the home folder and make a local socket path absolute when it is
/// relative. Used only for paths on this machine.
pub fn local_path(input: &str) -> Result<PathBuf, String> {
    let path = if let Some(rest) = input.strip_prefix("~/") {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .ok_or_else(|| "cannot resolve ~/: this account has no home folder".to_string())?;
        PathBuf::from(home).join(rest)
    } else {
        PathBuf::from(input)
    };
    if path.is_absolute() {
        Ok(path)
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&path))
            .map_err(|error| format!("cannot resolve {}: {error}", path.display()))
    }
}

fn remove_owned_socket(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_socket()) {
            let _ = std::fs::remove_file(path);
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

fn display_addr(addr: SocketAddr) -> String {
    match addr {
        SocketAddr::V4(addr) => format!("{}:{}", addr.ip(), addr.port()),
        SocketAddr::V6(addr) => format!("[{}]:{}", addr.ip(), addr.port()),
    }
}

/// Whether this platform has local Unix sockets at all.
pub const UNIX_SOCKETS: bool = cfg!(unix);
