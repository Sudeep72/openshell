// SPDX-License-Identifier: Apache-2.0

//! Shared host-side socket binding for runtime-initiated Sandbox Protocol
//! listeners (dedicated and multi-tenant routed).

use std::io;
use std::net::SocketAddr;
#[cfg(unix)]
use std::path::{Path, PathBuf};

/// Bind a non-blocking TCP listener with `SO_REUSEADDR`.
pub fn bind_tcp(address: SocketAddr, backlog: i32) -> io::Result<tokio::net::TcpListener> {
    let socket = socket2::Socket::new(
        socket2::Domain::for_address(address),
        socket2::Type::STREAM,
        Some(socket2::Protocol::TCP),
    )?;
    socket.set_reuse_address(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&address.into())?;
    socket.listen(backlog)?;
    tokio::net::TcpListener::from_std(socket.into())
}

/// Removes a bound Unix domain socket on drop iff its inode still matches the
/// socket this listener created.
#[cfg(unix)]
#[derive(Debug)]
pub struct UnixSocketGuard {
    path: PathBuf,
    inode: u64,
}

#[cfg(unix)]
impl Drop for UnixSocketGuard {
    fn drop(&mut self) {
        use std::os::unix::fs::MetadataExt as _;

        if std::fs::symlink_metadata(&self.path).is_ok_and(|metadata| metadata.ino() == self.inode)
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Bind a Unix domain socket at `path` safely, refusing symlinked parents,
/// unprivileged foreign-owned parents, live sockets, foreign-owned inodes, or
/// non-socket targets.
#[cfg(unix)]
pub fn bind_unix_socket(path: &Path) -> io::Result<(tokio::net::UnixListener, UnixSocketGuard)> {
    use std::os::unix::fs::{
        FileTypeExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
    };

    let euid = rustix::process::geteuid().as_raw();
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Unix control socket path must have a parent directory",
            )
        })?;
    let parent_file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(parent)?;
    let parent_meta = parent_file.metadata()?;
    let sticky_root_dir = parent_meta.uid() == 0 && (parent_meta.mode() & 0o1000) != 0;
    if parent_meta.uid() != euid && !sticky_root_dir {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refusing to bind control socket in a directory owned by another user",
        ));
    }

    // Never replace a live socket, another user's inode, or a non-socket (including symlinks).
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.file_type().is_socket() || metadata.uid() != euid {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "refusing to replace unowned control socket",
                ));
            }
            let probe = socket2::Socket::new(socket2::Domain::UNIX, socket2::Type::STREAM, None)?;
            probe.set_nonblocking(true)?;
            match probe.connect(&socket2::SockAddr::unix(path)?) {
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                    std::fs::remove_file(path)?;
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "control socket is still active",
                    ));
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    let listener = tokio::net::UnixListener::bind(path)?;
    let bound_meta = std::fs::symlink_metadata(path)?;
    if !bound_meta.file_type().is_socket() || bound_meta.uid() != euid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "bound control socket was replaced before permissions were applied",
        ));
    }
    // Register the guard before chmod so a chmod failure still unlinks the socket.
    let guard = UnixSocketGuard {
        path: path.to_path_buf(),
        inode: bound_meta.ino(),
    };
    // Runtime and supervisor can have different UIDs (e.g. rootless containers).
    // TLS pins each sandbox generation; the socket carries only Sandbox Protocol.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666))?;
    Ok((listener, guard))
}

/// Non-blocking Linux host `AF_VSOCK` listener with optional peer-CID filter.
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub struct VsockListener {
    listener: tokio::io::unix::AsyncFd<socket2::Socket>,
    allowed_cid: Option<u32>,
}

#[cfg(target_os = "linux")]
impl VsockListener {
    /// Bind on `port` (`0` lets the kernel pick an ephemeral port) and return
    /// the listener along with its bound port.
    pub fn bind(port: u32, allowed_cid: Option<u32>) -> io::Result<(Self, u32)> {
        let bind_port = if port == 0 {
            libc::VMADDR_PORT_ANY
        } else {
            port
        };
        let socket = socket2::Socket::new(socket2::Domain::VSOCK, socket2::Type::STREAM, None)?;
        socket.set_nonblocking(true)?;
        socket.bind(&socket2::SockAddr::vsock(libc::VMADDR_CID_ANY, bind_port))?;
        socket.listen(64)?;
        let bound_port = socket
            .local_addr()?
            .as_vsock_address()
            .map(|(_, bound)| bound)
            .ok_or_else(|| io::Error::other("bound vsock socket has no vsock address"))?;
        // SAFETY: `socket` owns a valid descriptor and is moved into `AsyncFd`.
        // The descriptor is never closed or replaced while registered.
        #[allow(unsafe_code)]
        let listener = unsafe { tokio::io::unix::AsyncFd::register(socket)? };
        Ok((
            Self {
                listener,
                allowed_cid,
            },
            bound_port,
        ))
    }

    pub async fn accept(&self) -> io::Result<tokio::net::UnixStream> {
        loop {
            let mut ready = self.listener.readable().await?;
            match ready.try_io(|fd| fd.get_ref().accept()) {
                Ok(Ok((socket, address))) => {
                    if let Some(expected_cid) = self.allowed_cid
                        && address.as_vsock_address().map(|(cid, _)| cid) != Some(expected_cid)
                    {
                        continue;
                    }
                    socket.set_nonblocking(true)?;
                    return tokio::net::UnixStream::from_std(std::os::unix::net::UnixStream::from(
                        socket,
                    ));
                }
                Ok(Err(error)) => return Err(error),
                Err(_) => {}
            }
        }
    }
}
