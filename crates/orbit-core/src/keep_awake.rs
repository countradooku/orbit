//! Keeping the computer from going to sleep while agents work.
//!
//! [`acquire`] returns a [`Hold`]; the computer may sleep again once the
//! hold is dropped. Each platform takes the inhibitor its own way, and each
//! way ends by itself if this process dies, so a crash never leaves the
//! computer awake:
//!
//! * **Linux:** `systemd-inhibit --what=idle:sleep` (systemd-logind's
//!   `Inhibit` call), holding a `cat` that reads this process's pipe. The
//!   pipe closes when the hold is dropped or the process dies; `cat` ends,
//!   and logind releases the lock with it.
//! * **macOS:** `caffeinate -i -w <pid>` (an IOPMAssertion that prevents idle
//!   sleep), which also ends with this process.
//! * **Windows:** `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)`
//!   on a thread of its own, which the system forgets when the thread or
//!   the process ends.
//!
//! The display may still turn off; only the system stays up. Without the
//! platform's tool (a Linux without systemd), [`acquire`] returns `None`.

/// The reason shown by the system (`systemd-inhibit --list`, `pmset -g assertions`).
pub const REASON: &str = "Agents are working";

/// The computer stays awake while this lives.
pub struct Hold {
    #[cfg(not(test))]
    inner: imp::Hold,
}

impl Hold {
    /// Whether the inhibitor still holds. A tool that could not take it
    /// (logind refused, the tool is missing) has exited.
    pub fn holds(&mut self) -> bool {
        #[cfg(not(test))]
        return self.inner.holds();
        #[cfg(test)]
        true
    }
}

/// Takes the platform's sleep inhibitor, or `None` when it has none.
pub fn acquire() -> Option<Hold> {
    // Unit tests never touch the real computer's power settings.
    #[cfg(test)]
    return Some(Hold {});
    #[cfg(not(test))]
    match imp::Hold::take() {
        Ok(inner) => Some(Hold { inner }),
        Err(err) => {
            log::info!("can't keep the computer awake: {err}");
            None
        }
    }
}

#[cfg(all(unix, not(test)))]
mod imp {
    use std::process::{Child, Command, Stdio};

    pub struct Hold {
        child: Child,
    }

    impl Hold {
        pub fn take() -> std::io::Result<Self> {
            let child = command().stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
            Ok(Self { child })
        }

        pub fn holds(&mut self) -> bool {
            matches!(self.child.try_wait(), Ok(None))
        }
    }

    #[cfg(target_os = "macos")]
    fn command() -> Command {
        let mut command = Command::new("caffeinate");
        command.arg("-i").arg("-w").arg(std::process::id().to_string());
        command
    }

    #[cfg(not(target_os = "macos"))]
    fn command() -> Command {
        let mut command = Command::new("systemd-inhibit");
        command.args([
            "--what=idle:sleep",
            "--who=Orbit",
            &format!("--why={}", super::REASON),
            "--mode=block",
            "cat",
        ]);
        command
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            // Closing the pipe ends `cat` (Linux); killing the tool ends the
            // hold at once on every platform.
            drop(self.child.stdin.take());
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[cfg(all(windows, not(test)))]
mod imp {
    use std::sync::mpsc::{Sender, channel};

    const ES_CONTINUOUS: u32 = 0x8000_0000;
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
    }

    /// The execution state belongs to the thread that set it, so a thread
    /// of its own holds it until told to stop.
    pub struct Hold {
        stop: Option<Sender<()>>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Hold {
        pub fn take() -> std::io::Result<Self> {
            let (stop, stopped) = channel::<()>();
            let (ready, held) = channel::<bool>();
            let thread = std::thread::Builder::new().name("orbit-keep-awake".into()).spawn(move || {
                // SAFETY: a plain Win32 call with flag constants.
                let ok = unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) } != 0;
                let _ = ready.send(ok);
                if ok {
                    let _ = stopped.recv();
                    // SAFETY: as above; clears this thread's requirement.
                    unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
                }
            })?;
            if !held.recv().unwrap_or(false) {
                let _ = thread.join();
                return Err(std::io::Error::other("SetThreadExecutionState failed"));
            }
            Ok(Self { stop: Some(stop), thread: Some(thread) })
        }

        pub fn holds(&mut self) -> bool {
            self.thread.as_ref().is_some_and(|t| !t.is_finished())
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            drop(self.stop.take());
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

#[cfg(all(not(unix), not(windows), not(test)))]
mod imp {
    pub struct Hold;

    impl Hold {
        pub fn take() -> std::io::Result<Self> {
            Err(std::io::Error::other("not supported on this platform"))
        }

        pub fn holds(&mut self) -> bool {
            false
        }
    }
}
