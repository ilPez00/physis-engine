//! A pseudo-terminal for the desktop's terminal tab.
//!
//! The shell is a POSIX thing: a PTY is `/dev/ptmx` plus a login session.
//! The desktop still has to *compile* where that does not exist (Windows), so
//! this module has one surface and two implementations: the real one on Unix,
//! and a stub everywhere else that refuses with the reason. The terminal tab
//! then shows that reason instead of pretending to have a shell.

use std::io;

/// The master side of a PTY: the desktop reads the shell's output from it and
/// writes the user's commands into it.
pub struct Master {
    #[cfg(unix)]
    file: std::fs::File,
    #[cfg(not(unix))]
    _never: (),
}

impl Master {
    /// Read whatever the shell has produced. `Ok(0)` means "nothing yet".
    pub fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(unix)]
        {
            use std::io::Read;
            self.file.read(buf)
        }
        #[cfg(not(unix))]
        {
            let _ = buf;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "the terminal needs a POSIX PTY — not available on this platform",
            ))
        }
    }

    /// Send the user's line to the shell.
    pub fn write_line(&mut self, line: &str) -> io::Result<()> {
        #[cfg(unix)]
        {
            use std::io::Write;
            self.file.write_all(line.as_bytes())?;
            self.file.flush()
        }
        #[cfg(not(unix))]
        {
            let _ = line;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "the terminal needs a POSIX PTY — not available on this platform",
            ))
        }
    }
}

/// Start `shell` on a fresh PTY.
///
/// On Unix this is the real thing: `posix_openpt`, a fork, `setsid`, the
/// slave wired to the child's stdio, and `execvp`. Everywhere else it refuses,
/// with the reason, so the terminal tab can say why there is no shell.
pub fn spawn(shell: &str) -> io::Result<Master> {
    #[cfg(unix)]
    {
        unix::spawn(shell)
    }
    #[cfg(not(unix))]
    {
        let _ = shell;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the terminal needs a POSIX PTY — not available on this platform",
        ))
    }
}

#[cfg(unix)]
mod unix {
    use super::Master;
    use std::io;
    use std::os::fd::FromRawFd;

    pub(super) fn spawn(shell: &str) -> io::Result<Master> {
        unsafe {
            let master_fd = libc::posix_openpt(libc::O_RDWR);
            if master_fd < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::grantpt(master_fd) < 0 || libc::unlockpt(master_fd) < 0 {
                let _ = libc::close(master_fd);
                return Err(io::Error::last_os_error());
            }
            match libc::fork() {
                -1 => {
                    let _ = libc::close(master_fd);
                    Err(io::Error::last_os_error())
                }
                0 => {
                    // Child: setsid, attach slave to stdio, exec the shell.
                    libc::setsid();
                    let slave = libc::ptsname(master_fd);
                    let slave_fd = libc::open(slave, libc::O_RDWR);
                    if slave_fd >= 0 {
                        let _ = libc::ioctl(slave_fd, libc::TIOCSCTTY, 0);
                        libc::dup2(slave_fd, libc::STDIN_FILENO);
                        libc::dup2(slave_fd, libc::STDOUT_FILENO);
                        libc::dup2(slave_fd, libc::STDERR_FILENO);
                        if slave_fd > 2 {
                            let _ = libc::close(slave_fd);
                        }
                    }
                    let shell = std::ffi::CString::new(shell).unwrap();
                    let argv: [*const libc::c_char; 2] = [shell.as_ptr(), std::ptr::null()];
                    libc::execvp(shell.as_ptr(), argv.as_ptr());
                    libc::_exit(127);
                }
                _ => {
                    // Parent: wrap the master fd in a File, make it non-blocking.
                    let file = std::fs::File::from_raw_fd(master_fd);
                    let flags = libc::fcntl(master_fd, libc::F_GETFL);
                    if flags >= 0 {
                        let _ = libc::fcntl(master_fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
                    }
                    Ok(Master { file })
                }
            }
        }
    }
}
