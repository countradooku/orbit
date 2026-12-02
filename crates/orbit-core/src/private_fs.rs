//! Owner-only files and folders for Orbit's data directory.
//!
//! The data directory holds conversation history and attachments. On Unix
//! a typical `022` umask would leave a freshly created folder (and the files
//! in it) readable by every local account whenever its parent is traversable,
//! for example when `ORBIT_DATA` points somewhere under a shared folder. So
//! Orbit creates its own data folder with mode `0700` and its files with
//! `0600` from the outset. On Windows the per-user profile's ACL already
//! keeps them private, and these are the ordinary calls.

use std::fs::{self, OpenOptions};
use std::io;
use std::path::Path;

/// Mode of a folder Orbit creates for its data.
#[cfg(unix)]
pub const DIR_MODE: u32 = 0o700;
/// Mode of a file Orbit creates in its data folder.
#[cfg(unix)]
pub const FILE_MODE: u32 = 0o600;

/// Creates `dir` (and any missing parents) if it does not exist yet. The
/// folder itself is created owner-only; missing parents get the ordinary
/// permissions, since they are not Orbit's. An existing folder is left as
/// it is: the user may have chosen its permissions on purpose.
pub fn create_dir_all(dir: &Path) -> io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(DIR_MODE);
    }
    match builder.create(dir) {
        Ok(()) => Ok(()),
        // Another process (or thread) created it meanwhile.
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists && dir.is_dir() => Ok(()),
        Err(err) => Err(err),
    }
}

/// [`OpenOptions`] whose newly created files are owner-only.
pub fn options() -> OpenOptions {
    #[allow(unused_mut)]
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(FILE_MODE);
    }
    options
}

/// [`fs::write`] for a file in the data folder: a new file is owner-only.
pub fn write(path: &Path, data: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    options().write(true).create(true).truncate(true).open(path)?.write_all(data)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn a_new_folder_is_owner_only_and_an_existing_one_is_kept() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("shared").join("Orbit");
        create_dir_all(&dir).unwrap();
        assert_eq!(mode(&dir), DIR_MODE);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o750)).unwrap();
        create_dir_all(&dir).unwrap();
        assert_eq!(mode(&dir), 0o750, "a folder that exists keeps its permissions");
    }

    #[test]
    fn a_new_file_is_owner_only() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("blob");
        write(&file, b"secret").unwrap();
        assert_eq!(mode(&file), FILE_MODE);
        assert_eq!(fs::read(&file).unwrap(), b"secret");
    }
}
