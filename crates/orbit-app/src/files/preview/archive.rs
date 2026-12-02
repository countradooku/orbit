//! ZIP archives: their entries as a list, and one entry read out (behind
//! its password when it has one) to preview on its own.

use std::io::{Cursor, Read};
use std::sync::Arc;

/// Archives browsed up to this size; larger ones offer Save as… only.
pub const MAX_ARCHIVE: u64 = 50 * 1024 * 1024;
/// An entry read out to preview at most.
pub const MAX_ENTRY: u64 = 16 * 1024 * 1024;
/// Entries listed at most.
const MAX_ENTRIES: usize = 20_000;

/// One entry of an archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveEntry {
    pub index: usize,
    /// Its path inside the archive, `/`-separated.
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub compressed: u64,
    pub encrypted: bool,
}

/// The listing of an archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub entries: Vec<ArchiveEntry>,
    /// More entries than [`MAX_ENTRIES`]: the rest are not listed.
    pub truncated: bool,
}

impl Listing {
    pub fn encrypted(&self) -> bool {
        self.entries.iter().any(|e| e.encrypted)
    }

    pub fn total_size(&self) -> u64 {
        self.entries.iter().map(|e| e.size).sum()
    }
}

/// Why an entry couldn't be read.
#[derive(Debug, PartialEq, Eq)]
pub enum EntryError {
    /// It is encrypted and the password is missing or wrong.
    Password { wrong: bool },
    TooLarge,
    Invalid(String),
}

pub fn is_zip(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06")
}

/// Lists an archive's entries, in the order they are stored.
pub fn list(bytes: &[u8]) -> Result<Listing, String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("It isn’t a valid ZIP archive: {e}"))?;
    let total = zip.len();
    let mut entries = Vec::with_capacity(total.min(MAX_ENTRIES));
    for index in 0..total.min(MAX_ENTRIES) {
        // Raw: listing needs no password.
        let Ok(file) = zip.by_index_raw(index) else { continue };
        let name = file.name().map(|n| n.replace('\\', "/")).unwrap_or_else(|_| format!("entry {}", index + 1));
        entries.push(ArchiveEntry {
            index,
            is_dir: file.is_dir(),
            size: file.size(),
            compressed: file.compressed_size(),
            encrypted: file.encrypted(),
            name,
        });
    }
    Ok(Listing { entries, truncated: total > MAX_ENTRIES })
}

/// An entry's bytes, decrypted with `password` when it is encrypted.
pub fn read_entry(bytes: &[u8], index: usize, password: Option<&str>) -> Result<Arc<[u8]>, EntryError> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| EntryError::Invalid(e.to_string()))?;
    let raw = zip.by_index_raw(index).map_err(|e| EntryError::Invalid(e.to_string()))?;
    let (encrypted, size) = (raw.encrypted(), raw.size());
    drop(raw);
    if size > MAX_ENTRY {
        return Err(EntryError::TooLarge);
    }
    let file = match (encrypted, password) {
        (true, None) => return Err(EntryError::Password { wrong: false }),
        (true, Some(password)) => zip.by_index_decrypt(index, password.as_bytes()),
        (false, _) => zip.by_index(index),
    };
    let file = file.map_err(|e| match e {
        zip::result::ZipError::InvalidPassword => EntryError::Password { wrong: true },
        e => EntryError::Invalid(e.to_string()),
    })?;
    let mut data = Vec::with_capacity(size.min(MAX_ENTRY) as usize);
    // ZipCrypto checks a password by one byte: a wrong one may pass that
    // check and fail here, on the checksum.
    file.take(MAX_ENTRY).read_to_end(&mut data).map_err(|e| {
        if encrypted { EntryError::Password { wrong: true } } else { EntryError::Invalid(e.to_string()) }
    })?;
    Ok(data.into())
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    fn archive(encrypt: Option<&str>) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.add_directory("docs/", zip::write::SimpleFileOptions::default()).unwrap();
        let mut options = zip::write::SimpleFileOptions::default();
        if let Some(password) = encrypt {
            options = options.with_aes_encryption(zip::AesMode::Aes256, password);
        }
        zip.start_file("docs/readme.txt", options).unwrap();
        zip.write_all(b"hello from the archive").unwrap();
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn archives_list_their_entries_and_read_one() {
        let bytes = archive(None);
        assert!(is_zip(&bytes));
        let listing = list(&bytes).unwrap();
        assert_eq!(listing.entries.iter().map(|e| (e.name.as_str(), e.is_dir)).collect::<Vec<_>>(), [("docs/", true), ("docs/readme.txt", false)]);
        assert!(!listing.encrypted());
        assert_eq!(listing.total_size(), 22);
        assert_eq!(&*read_entry(&bytes, 1, None).unwrap(), b"hello from the archive");
        assert!(list(b"not a zip").is_err());
    }

    #[test]
    fn encrypted_entries_open_with_their_password() {
        let bytes = archive(Some("s3cret"));
        let listing = list(&bytes).unwrap();
        assert!(listing.encrypted());
        assert_eq!(read_entry(&bytes, 1, None), Err(EntryError::Password { wrong: false }));
        assert_eq!(read_entry(&bytes, 1, Some("nope")), Err(EntryError::Password { wrong: true }));
        assert_eq!(&*read_entry(&bytes, 1, Some("s3cret")).unwrap(), b"hello from the archive");
    }
}
