//! Starting a Chromium browser with the DevTools pipe: Orbit writes
//! commands into the browser's descriptor 3 and reads its descriptor 4.

use std::process::{Child, Command};

use anyhow::{Context as _, Result};

use crate::cdp::Connection;

/// Starts `command` (a browser with `--remote-debugging-pipe`) with the
/// pipe on its descriptors 3 and 4, in a process group of its own so
/// [`kill_group`] stops its helpers too, and starts reading the pipe on a
/// thread named `reader`. With `die_with_thread`, on Linux the browser gets
/// `SIGKILL` when the calling thread ends (`PR_SET_PDEATHSIG`): only for a
/// thread that lives as long as the process. The browser quits by itself
/// when its end of the pipe closes, which the kernel does when this process
/// ends, however it ends.
pub fn spawn(mut command: Command, reader: &str, die_with_thread: bool) -> Result<(Child, Connection)> {
    use std::os::fd::AsRawFd as _;
    use std::os::unix::process::CommandExt as _;

    // Orbit writes into `to_chrome`, the browser reads it as fd 3; the
    // browser writes to fd 4, Orbit reads `from_chrome`.
    let (chrome_reads, to_chrome) = pipe()?;
    let (from_chrome, chrome_writes) = pipe()?;
    let (read_fd, write_fd) = (chrome_reads.as_raw_fd(), chrome_writes.as_raw_fd());
    #[cfg(target_os = "linux")]
    let parent = unsafe { libc::getpid() };
    #[cfg(not(target_os = "linux"))]
    let _ = die_with_thread;
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        command.pre_exec(move || {
            // Its own process group, so the whole browser can be killed at once.
            libc::setpgid(0, 0);
            #[cfg(target_os = "linux")]
            if die_with_thread {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // Orbit ended before the line above: don't run orphaned.
                if libc::getppid() != parent {
                    libc::_exit(1);
                }
            }
            // Move the pipe ends out of the way first, then onto 3 and 4
            // (dup2 clears close-on-exec on the copies).
            let read_high = libc::fcntl(read_fd, libc::F_DUPFD_CLOEXEC, 10);
            let write_high = libc::fcntl(write_fd, libc::F_DUPFD_CLOEXEC, 10);
            if read_high < 0 || write_high < 0 || libc::dup2(read_high, 3) < 0 || libc::dup2(write_high, 4) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let program = command.get_program().to_string_lossy().into_owned();
    let child = command.spawn().with_context(|| format!("starting {program}"))?;
    // The browser's ends now live in the browser only: closing ours lets
    // each side see the other go away.
    drop(chrome_reads);
    drop(chrome_writes);

    let connection = Connection::new(std::fs::File::from(to_chrome));
    let from_chrome = std::fs::File::from(from_chrome);
    let reading = connection.clone();
    std::thread::Builder::new()
        .name(reader.to_owned())
        .spawn(move || reading.read_from(from_chrome))
        .context("starting the browser's reader")?;
    Ok((child, connection))
}

/// Kills the browser started by [`spawn`] and every process it started (its
/// process group), and reaps it on another thread.
pub fn kill_group(mut child: Child) {
    // SAFETY: the group's id is the browser's own pid (`setpgid(0, 0)`).
    unsafe {
        libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
    }
    let _ = child.kill();
    std::thread::Builder::new()
        .name("orbit-chrome-reap".into())
        .spawn(move || {
            let _ = child.wait();
        })
        .map(drop)
        .unwrap_or_default();
}

fn pipe() -> Result<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)> {
    use std::os::fd::FromRawFd as _;
    let mut fds = [0; 2];
    // Close-on-exec, so no other child inherits the pipe.
    #[cfg(target_os = "linux")]
    let result = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    #[cfg(not(target_os = "linux"))]
    let result = unsafe {
        let result = libc::pipe(fds.as_mut_ptr());
        if result == 0 {
            libc::fcntl(fds[0], libc::F_SETFD, libc::FD_CLOEXEC);
            libc::fcntl(fds[1], libc::F_SETFD, libc::FD_CLOEXEC);
        }
        result
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error()).context("creating the browser's pipe");
    }
    Ok(unsafe { (std::os::fd::OwnedFd::from_raw_fd(fds[0]), std::os::fd::OwnedFd::from_raw_fd(fds[1])) })
}
