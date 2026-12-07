//! Per-user desktop ownership and bounded local request forwarding.
//!
//! The caller supplies its private application directory (resolved through Env)
//! and should resolve request paths before forwarding them. The first process
//! handles its own CLI request; only subsequent processes enqueue requests.

use std::path::{Path, PathBuf};

use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

const MAX_REQUEST_BYTES: usize = 16 * 1024;
const MAX_PATH_BYTES: usize = 4096;
const MAX_VIEW_BYTES: usize = 128;
const MAX_SELECT_BYTES: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub path: PathBuf,
    pub view: Option<String>,
    pub overlay: bool,
    #[serde(default)]
    pub pin: bool,
    #[serde(default)]
    pub watch: Option<u64>,
    /// Carry the launching request's `--workbench` mode into the running window.
    #[serde(default)]
    pub workbench: bool,
    /// Carry `--select` so a second launch still opens the object it named.
    #[serde(default)]
    pub select: Option<String>,
}

impl Request {
    fn validate(&self) -> Result<()> {
        let path = self.path.as_os_str().as_encoded_bytes();
        ensure!(
            !path.is_empty() && path.len() <= MAX_PATH_BYTES && !path.contains(&0),
            "session request path must contain 1..={MAX_PATH_BYTES} bytes without NUL"
        );
        if let Some(view) = &self.view {
            ensure!(
                !view.is_empty()
                    && view.len() <= MAX_VIEW_BYTES
                    && !view.chars().any(char::is_control),
                "session request view must contain 1..={MAX_VIEW_BYTES} bytes without controls"
            );
        }
        if let Some(select) = &self.select {
            ensure!(
                !select.is_empty()
                    && select.len() <= MAX_SELECT_BYTES
                    && !select.chars().any(char::is_control),
                "session request select must contain 1..={MAX_SELECT_BYTES} bytes without controls"
            );
        }
        Ok(())
    }
}

pub enum Start {
    Forwarded,
    Owner(Session),
}

pub struct Session {
    #[cfg(unix)]
    inner: unix::Owner,
}

impl Session {
    /// Acquire desktop ownership, or forward to the existing owner.
    ///
    /// The directory must be dedicated to this application and user, not a
    /// project. Non-Unix targets open an independent window without transport.
    pub fn start(directory: impl AsRef<Path>, request: Request) -> Result<Start> {
        request.validate()?;
        let payload = serde_json::to_vec(&request)?;
        ensure!(
            payload.len() <= MAX_REQUEST_BYTES,
            "session request too large"
        );
        #[cfg(unix)]
        {
            unix::start(directory.as_ref(), &payload)
        }
        #[cfg(not(unix))]
        {
            let _ = directory;
            Ok(Start::Owner(Self {}))
        }
    }

    pub fn try_recv(&self) -> Option<Request> {
        #[cfg(unix)]
        {
            self.inner.receiver.try_recv().ok()
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    /// Install the UI wakeup, including requests queued before UI creation.
    pub fn wake_with(&self, context: egui::Context) {
        #[cfg(unix)]
        {
            *self.inner.wake.lock().unwrap_or_else(|e| e.into_inner()) = Some(context.clone());
        }
        context.request_repaint();
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use anyhow::{bail, Context};
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{
        DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt,
    };
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    const LOCK_NAME: &str = "desktop.lock";
    const SOCKET_NAME: &str = "desktop.sock";
    const IO_TIMEOUT: Duration = Duration::from_millis(500);
    const START_TIMEOUT: Duration = Duration::from_secs(2);
    const POLL_INTERVAL: Duration = Duration::from_millis(10);

    pub(super) struct Owner {
        pub(super) receiver: mpsc::Receiver<Request>,
        pub(super) wake: Arc<Mutex<Option<egui::Context>>>,
        stop: Arc<AtomicBool>,
        worker: Option<JoinHandle<()>>,
        socket: SocketFile,
        // Never unlink the lock file: a replacement inode permits two owners.
        _lock: File,
    }

    impl Drop for Owner {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
            self.socket.remove_if_own();
        }
    }

    struct SocketFile {
        path: PathBuf,
        device: u64,
        inode: u64,
    }

    impl SocketFile {
        fn remove_if_own(&self) {
            if let Ok(metadata) = fs::symlink_metadata(&self.path) {
                if metadata.file_type().is_socket()
                    && metadata.dev() == self.device
                    && metadata.ino() == self.inode
                {
                    let _ = fs::remove_file(&self.path);
                }
            }
        }
    }

    impl Drop for SocketFile {
        fn drop(&mut self) {
            self.remove_if_own();
        }
    }

    fn private_metadata(metadata: &fs::Metadata) -> Result<()> {
        // SAFETY: geteuid has no arguments or memory preconditions.
        ensure!(
            metadata.uid() == unsafe { libc::geteuid() },
            "session files belong to another user"
        );
        ensure!(
            metadata.mode() & 0o077 == 0,
            "session files must be private (directory 0700, files 0600)"
        );
        Ok(())
    }

    pub(super) fn start(directory: &Path, payload: &[u8]) -> Result<Start> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)
            .context("create private desktop session directory")?;
        let metadata = fs::symlink_metadata(directory)?;
        ensure!(
            metadata.is_dir() && !metadata.file_type().is_symlink(),
            "session directory must not be a symlink"
        );
        private_metadata(&metadata)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(directory.join(LOCK_NAME))
            .context("open desktop session lock")?;
        let metadata = lock.metadata()?;
        ensure!(
            metadata.is_file() && metadata.nlink() == 1,
            "session lock must be a regular file without hard links"
        );
        private_metadata(&metadata)?;
        let socket = directory.join(SOCKET_NAME);
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            // SAFETY: lock owns a valid descriptor for this entire operation.
            if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return own(lock, socket);
            }
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                if Instant::now() < deadline {
                    continue;
                }
                return Err(error.into());
            }
            if error.kind() != io::ErrorKind::WouldBlock {
                return Err(error).context("lock desktop session");
            }
            match connect(&socket, deadline) {
                Ok(mut stream) => {
                    let deadline = Instant::now() + IO_TIMEOUT;
                    write_until(&mut stream, &(payload.len() as u32).to_be_bytes(), deadline)?;
                    write_until(&mut stream, payload, deadline)?;
                    let mut ack = [0];
                    read_until(&mut stream, &mut ack, deadline)?;
                    ensure!(ack == [1], "desktop owner rejected request");
                    return Ok(Start::Forwarded);
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound
                            | io::ErrorKind::ConnectionRefused
                            | io::ErrorKind::WouldBlock
                    ) && Instant::now() < deadline =>
                {
                    thread::sleep(POLL_INTERVAL);
                }
                Err(error) => return Err(error).context("forward to desktop owner"),
            }
        }
    }

    fn own(lock: File, path: PathBuf) -> Result<Start> {
        // Only the lock holder may remove a stale socket. Never remove another
        // file type, or a socket that still accepts connections.
        match fs::symlink_metadata(&path) {
            Ok(metadata) => {
                ensure!(
                    metadata.file_type().is_socket(),
                    "session socket path contains a non-socket file"
                );
                private_metadata(&metadata)?;
                match connect(&path, Instant::now() + IO_TIMEOUT) {
                    // A successful connect is not proof of an owner: a socket
                    // that is being torn down can accept the connection and
                    // then report EOF on the first read. (Seen once in a full
                    // parallel test run: the lock was free, the previous
                    // owner was gone, and the check still bailed — a false
                    // positive that would abort a real launch.) Only a peer
                    // that keeps the stream open is live; an owner waits for a
                    // length header, so a probe read timing out means live and
                    // an immediate EOF/refusal means stale.
                    Ok(mut stream) => {
                        let live = match read_until(
                            &mut stream,
                            &mut [0u8; 1],
                            Instant::now() + IO_TIMEOUT,
                        ) {
                            Ok(()) => true,
                            Err(error) => !matches!(
                                error.kind(),
                                io::ErrorKind::UnexpectedEof
                                    | io::ErrorKind::ConnectionReset
                                    | io::ErrorKind::ConnectionRefused
                                    | io::ErrorKind::BrokenPipe
                            ),
                        };
                        if live {
                            bail!("session socket is live without its ownership lock");
                        }
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
                        ) => {}
                    Err(error) => return Err(error).context("check stale desktop socket"),
                }
                fs::remove_file(&path).context("remove stale desktop socket")?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let listener = UnixListener::bind(&path).context("bind private desktop socket")?;
        let metadata = fs::symlink_metadata(&path)?;
        let socket = SocketFile {
            path,
            device: metadata.dev(),
            inode: metadata.ino(),
        };
        fs::set_permissions(&socket.path, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let (sender, receiver) = mpsc::sync_channel(32);
        let wake: Arc<Mutex<Option<egui::Context>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let thread_wake = wake.clone();
        let worker = thread::Builder::new()
            .name("desktop-session".into())
            .spawn(move || {
                while !thread_stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let deadline = Instant::now() + IO_TIMEOUT;
                            if let Ok(request) = receive(&mut stream, deadline) {
                                if sender.try_send(request).is_ok() {
                                    if let Some(context) = thread_wake
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .as_ref()
                                    {
                                        context.request_repaint();
                                    }
                                    let _ = write_until(&mut stream, &[1], deadline);
                                }
                            }
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(POLL_INTERVAL)
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            })?;
        Ok(Start::Owner(Session {
            inner: Owner {
                receiver,
                wake,
                stop,
                worker: Some(worker),
                socket,
                _lock: lock,
            },
        }))
    }

    // A nonblocking connect is required: UnixStream::connect has no timeout,
    // and a full UNIX listen backlog can otherwise hang a secondary process.
    fn connect(path: &Path, deadline: Instant) -> io::Result<UnixStream> {
        let bytes = path.as_os_str().as_bytes();
        // SAFETY: all-zero is a valid initial sockaddr_un; fields set below.
        let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        if bytes.len() >= address.sun_path.len() || bytes.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid desktop socket path",
            ));
        }
        address.sun_family = libc::AF_UNIX as libc::sa_family_t;
        for (slot, byte) in address.sun_path.iter_mut().zip(bytes) {
            *slot = *byte as libc::c_char;
        }
        #[cfg(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        ))]
        {
            address.sun_len = std::mem::size_of_val(&address) as u8;
        }
        // SAFETY: socket takes scalar arguments and returns a new owned fd.
        let raw = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: raw is newly allocated and has exactly one owner.
        let stream = UnixStream::from(unsafe { OwnedFd::from_raw_fd(raw) });
        // SAFETY: stream owns a valid descriptor; no pointer arguments.
        if unsafe { libc::fcntl(stream.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
        stream.set_nonblocking(true)?;
        // SAFETY: address points to a fully initialized sockaddr_un of this size.
        let result = unsafe {
            libc::connect(
                stream.as_raw_fd(),
                (&address as *const libc::sockaddr_un).cast(),
                std::mem::size_of_val(&address) as libc::socklen_t,
            )
        };
        if result < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::EINPROGRESS) {
                return Err(error);
            }
            let mut poll = libc::pollfd {
                fd: stream.as_raw_fd(),
                events: libc::POLLOUT,
                revents: 0,
            };
            loop {
                let remaining = remaining(deadline)?;
                // SAFETY: poll points to one valid descriptor entry.
                let result = unsafe {
                    libc::poll(
                        &mut poll,
                        1,
                        remaining.as_millis().max(1).min(i32::MAX as u128) as i32,
                    )
                };
                if result > 0 {
                    if let Some(error) = stream.take_error()? {
                        return Err(error);
                    }
                    break;
                }
                if result == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "desktop connect timed out",
                    ));
                }
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
        }
        stream.set_nonblocking(false)?;
        Ok(stream)
    }

    fn remaining(deadline: Instant) -> io::Result<Duration> {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "desktop request timed out"))
    }

    fn read_until(
        stream: &mut UnixStream,
        mut buffer: &mut [u8],
        deadline: Instant,
    ) -> io::Result<()> {
        while !buffer.is_empty() {
            stream.set_read_timeout(Some(remaining(deadline)?))?;
            match stream.read(buffer) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "incomplete desktop request",
                    ))
                }
                Ok(count) => {
                    buffer = &mut buffer[count..];
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn write_until(
        stream: &mut UnixStream,
        mut buffer: &[u8],
        deadline: Instant,
    ) -> io::Result<()> {
        while !buffer.is_empty() {
            stream.set_write_timeout(Some(remaining(deadline)?))?;
            match stream.write(buffer) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "incomplete desktop write",
                    ))
                }
                Ok(count) => {
                    buffer = &buffer[count..];
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn receive(stream: &mut UnixStream, deadline: Instant) -> Result<Request> {
        let mut length = [0; 4];
        read_until(stream, &mut length, deadline)?;
        let length = u32::from_be_bytes(length) as usize;
        ensure!(
            length > 0 && length <= MAX_REQUEST_BYTES,
            "invalid desktop request size"
        );
        let mut payload = vec![0; length];
        read_until(stream, &mut payload, deadline)?;
        let request: Request = serde_json::from_slice(&payload)?;
        request.validate()?;
        Ok(request)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::atomic::AtomicU64;

        static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

        struct Directory(PathBuf);
        impl Directory {
            fn new() -> Self {
                let id = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
                let path = PathBuf::from("/tmp/opencode").join(format!(
                    "gui-session-{}-{id}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_nanos()
                ));
                Self(path)
            }
        }
        impl Drop for Directory {
            fn drop(&mut self) {
                // Only known files in this test's unique directory; no recursion.
                let _ = fs::remove_file(self.0.join(LOCK_NAME));
                let _ = fs::remove_file(self.0.join(SOCKET_NAME));
                let _ = fs::remove_dir(&self.0);
            }
        }

        fn request(path: &str) -> Request {
            Request {
                path: path.into(),
                view: Some("world".into()),
                overlay: false,
                pin: false,
                watch: None,
                workbench: false,
                select: None,
            }
        }

        #[test]
        fn workbench_selection_round_trips_and_is_validated() {
            let mut original = request("/primary");
            assert!(!original.workbench);
            assert!(original.select.is_none());
            original.workbench = true;
            original.select = Some("file:src/lib.rs".into());
            original.validate().unwrap();
            let json = serde_json::to_string(&original).unwrap();
            assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), original);
            for bad in ["", "with\ncontrol"] {
                let mut invalid = original.clone();
                invalid.select = Some(bad.into());
                assert!(invalid.validate().is_err(), "{bad:?} must be refused");
            }
            let mut oversized = original;
            oversized.select = Some("x".repeat(crate::session::MAX_SELECT_BYTES + 1));
            assert!(oversized.validate().is_err());
        }

        fn owner(directory: &Path) -> Session {
            match Session::start(directory, request("/primary")).unwrap() {
                Start::Owner(session) => session,
                Start::Forwarded => panic!("expected owner"),
            }
        }

        #[test]
        fn primary_secondary_forwarding_and_permissions() {
            let directory = Directory::new();
            let session = owner(&directory.0);
            assert!(session.try_recv().is_none(), "primary handles its own CLI");
            assert_eq!(fs::metadata(&directory.0).unwrap().mode() & 0o777, 0o700);
            for name in [LOCK_NAME, SOCKET_NAME] {
                assert_eq!(
                    fs::metadata(directory.0.join(name)).unwrap().mode() & 0o777,
                    0o600
                );
            }
            let incoming = request("/secondary");
            assert!(matches!(
                Session::start(&directory.0, incoming.clone()).unwrap(),
                Start::Forwarded
            ));
            assert_eq!(session.try_recv(), Some(incoming));
            assert!(session.try_recv().is_none());
        }

        #[test]
        fn malformed_oversize_and_invalid_requests_do_not_reach_ui() {
            let directory = Directory::new();
            let session = owner(&directory.0);
            for payload in [
                b"not json".to_vec(),
                serde_json::to_vec(&request("")).unwrap(),
                serde_json::to_vec(&Request {
                    view: Some("x".repeat(MAX_VIEW_BYTES + 1)),
                    ..request("/ok")
                })
                .unwrap(),
            ] {
                let mut stream =
                    connect(&directory.0.join(SOCKET_NAME), Instant::now() + IO_TIMEOUT).unwrap();
                let deadline = Instant::now() + IO_TIMEOUT;
                write_until(&mut stream, &(payload.len() as u32).to_be_bytes(), deadline).unwrap();
                write_until(&mut stream, &payload, deadline).unwrap();
                assert!(read_until(&mut stream, &mut [0], deadline).is_err());
            }
            let mut stream =
                connect(&directory.0.join(SOCKET_NAME), Instant::now() + IO_TIMEOUT).unwrap();
            let deadline = Instant::now() + IO_TIMEOUT;
            write_until(
                &mut stream,
                &((MAX_REQUEST_BYTES + 1) as u32).to_be_bytes(),
                deadline,
            )
            .unwrap();
            assert!(
                read_until(&mut stream, &mut [0], deadline).is_err(),
                "reject length before allocating or waiting for payload"
            );
            assert!(session.try_recv().is_none());
            assert!(
                Session::start(&directory.0, request(&"x".repeat(MAX_PATH_BYTES + 1))).is_err()
            );
            assert!(Session::start(&directory.0, request("")).is_err());
            assert!(matches!(
                Session::start(&directory.0, request("/valid")).unwrap(),
                Start::Forwarded
            ));
            assert_eq!(session.try_recv(), Some(request("/valid")));
        }

        #[test]
        fn owner_handover_and_stale_socket_recovery() {
            let directory = Directory::new();
            let session = owner(&directory.0);
            drop(session);
            assert!(!directory.0.join(SOCKET_NAME).exists());
            let lock_inode = fs::metadata(directory.0.join(LOCK_NAME)).unwrap().ino();
            let listener = UnixListener::bind(directory.0.join(SOCKET_NAME)).unwrap();
            fs::set_permissions(
                directory.0.join(SOCKET_NAME),
                fs::Permissions::from_mode(0o600),
            )
            .unwrap();
            drop(listener);
            let session = owner(&directory.0);
            assert_eq!(
                fs::metadata(directory.0.join(LOCK_NAME)).unwrap().ino(),
                lock_inode
            );
            assert!(matches!(
                Session::start(&directory.0, request("/handover")).unwrap(),
                Start::Forwarded
            ));
            assert_eq!(session.try_recv(), Some(request("/handover")));
        }

        #[test]
        fn preserves_live_socket_and_non_socket_user_files() {
            let directory = Directory::new();
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&directory.0)
                .unwrap();
            let path = directory.0.join(SOCKET_NAME);
            let listener = UnixListener::bind(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            let inode = fs::metadata(&path).unwrap().ino();
            assert!(Session::start(&directory.0, request("/ok")).is_err());
            assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
            drop(listener);
            fs::remove_file(&path).unwrap();
            fs::write(&path, "user data").unwrap();
            assert!(Session::start(&directory.0, request("/ok")).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), "user data");
        }

        #[test]
        fn owner_drop_preserves_replacement_file() {
            let directory = Directory::new();
            let session = owner(&directory.0);
            let path = directory.0.join(SOCKET_NAME);
            fs::remove_file(&path).unwrap();
            fs::write(&path, "replacement data").unwrap();
            drop(session);
            assert_eq!(fs::read_to_string(&path).unwrap(), "replacement data");
        }

        #[test]
        fn refuses_public_directory_and_symlinks() {
            let directory = Directory::new();
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&directory.0)
                .unwrap();
            fs::set_permissions(&directory.0, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(Session::start(&directory.0, request("/ok")).is_err());
            fs::set_permissions(&directory.0, fs::Permissions::from_mode(0o700)).unwrap();
            let link = Directory::new();
            std::os::unix::fs::symlink(&directory.0, &link.0).unwrap();
            assert!(Session::start(&link.0, request("/ok")).is_err());
            fs::remove_file(&link.0).unwrap();
            std::os::unix::fs::symlink("missing", directory.0.join(LOCK_NAME)).unwrap();
            assert!(Session::start(&directory.0, request("/ok")).is_err());
        }

        #[test]
        fn stalled_client_is_bounded_and_wakeup_handles_queued_requests() {
            let directory = Directory::new();
            let session = owner(&directory.0);
            let _stalled =
                connect(&directory.0.join(SOCKET_NAME), Instant::now() + IO_TIMEOUT).unwrap();
            let started = Instant::now();
            // Allow one full read timeout plus the following valid exchange.
            thread::sleep(IO_TIMEOUT + POLL_INTERVAL * 3);
            assert!(matches!(
                Session::start(&directory.0, request("/after-stall")).unwrap(),
                Start::Forwarded
            ));
            let context = egui::Context::default();
            let wakeups = Arc::new(AtomicU64::new(0));
            let counter = wakeups.clone();
            context.set_request_repaint_callback(move |_| {
                counter.fetch_add(1, Ordering::Relaxed);
            });
            session.wake_with(context);
            assert!(wakeups.load(Ordering::Relaxed) > 0);
            assert_eq!(session.try_recv(), Some(request("/after-stall")));
            assert!(started.elapsed() < Duration::from_secs(3));
        }
    }
}
