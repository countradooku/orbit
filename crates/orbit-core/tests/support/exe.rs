//! Putting a test's fake agent binary in place.

use std::path::Path;

/// Puts the program `from` at `to`, ready to run.
///
/// On macOS it is a clone of the file (`std::fs::copy` clones on APFS):
/// a file of its own, never a hard link. Every hard link shares one
/// inode, and when one of them is run the kernel gives syspolicyd *a*
/// path to that inode, not necessarily the one that was run. Tests delete
/// their temp dirs as they finish, so that path may already be gone;
/// syspolicyd then cannot read the file and kills the new process with
/// SIGKILL ("Malware rejection" in the system log). A clone is also
/// written without a file descriptor, so it cannot leak into a fork.
///
/// Elsewhere on Unix it is a hard link, never a copy. A copy is written
/// through a file descriptor, and any test thread that forks meanwhile
/// (they all start agents) hands that descriptor to its child until the
/// child execs; running the copy in that window fails with ETXTBSY ("Text
/// file busy") on Linux. A link opens nothing for writing. The fake still
/// finds its script beside `to`: a process's own path is the one it was
/// started by. A copy is the fallback across file systems.
pub fn install(from: &Path, to: &Path) {
    #[cfg(all(unix, not(target_os = "macos")))]
    if std::fs::hard_link(from, to).is_ok() {
        return;
    }
    std::fs::copy(from, to).unwrap_or_else(|e| panic!("copying {} to {}: {e}", from.display(), to.display()));
}

/// Each fake is a file of its own on macOS: no other test's temp dir can
/// be the path syspolicyd is given for it.
#[cfg(target_os = "macos")]
#[test]
fn a_fake_is_a_file_of_its_own_on_macos() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let from = std::env::current_exe().unwrap();
    let to = dir.path().join("fake");
    install(&from, &to);
    assert_ne!(std::fs::metadata(&from).unwrap().ino(), std::fs::metadata(&to).unwrap().ino());
    assert_eq!(std::fs::metadata(&to).unwrap().nlink(), 1);
}
