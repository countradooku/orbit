//! The on-device cache: the paired hosts and, per host, the last thread
//! list and the last-opened timelines, so the app starts on the
//! last-known state with no connection.
//!
//! It is one SQLite file. Every value is sealed with ChaCha20-Poly1305
//! under a 32-byte key the app keeps in the Keychain (iOS) or the Android
//! Keystore, with the row's table and keys as associated data, so a value
//! can neither be read without the key nor moved to another row. Only row
//! keys are in the clear: host ids (random), the kind of value and thread
//! ids. A cache that does not open with the key it is given (a reinstalled
//! app whose Keychain item is gone) is emptied rather than trusted.
//!
//! Paired hosts' device tokens live here too, sealed like everything else;
//! the key that unseals them never leaves the platform's secure storage
//! except to open this file.

use std::path::Path;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// The file in the app's data folder.
pub const FILE: &str = "orbit-cache.sqlite";
/// Timelines kept per host: the most recently opened.
pub const KEEP_TIMELINES: usize = 8;
/// Rows kept per cached timeline: its newest.
pub const KEEP_ROWS: usize = 300;

/// Bumped when the cached shapes change; older caches are emptied.
const SCHEMA: i64 = 1;
/// Sealed with the key so a wrong key is noticed on open.
const CANARY: &[u8] = b"orbit-mobile-cache";

#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error("the cache key must be 32 bytes, not {0}")]
    KeyLength(usize),
    #[error("the cache database: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("a cached value: {0}")]
    Value(String),
}

pub struct Cache {
    db: Connection,
    cipher: ChaCha20Poly1305,
    /// The cache held values sealed with another key, and was emptied.
    pub(crate) reset_on_open: bool,
}

impl Cache {
    /// Opens (or creates) the cache in `dir` with `key`.
    pub fn open(dir: &Path, key: &[u8]) -> Result<Self, CacheError> {
        std::fs::create_dir_all(dir).map_err(|e| CacheError::Value(e.to_string()))?;
        Self::open_at(&dir.join(FILE), key)
    }

    /// In memory, for tests.
    pub fn in_memory(key: &[u8]) -> Result<Self, CacheError> {
        Self::with(Connection::open_in_memory()?, key)
    }

    fn open_at(path: &Path, key: &[u8]) -> Result<Self, CacheError> {
        let db = Connection::open(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        Self::with(db, key)
    }

    fn with(db: Connection, key: &[u8]) -> Result<Self, CacheError> {
        if key.len() != 32 {
            return Err(CacheError::KeyLength(key.len()));
        }
        let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS meta (name TEXT PRIMARY KEY, value BLOB NOT NULL);
             CREATE TABLE IF NOT EXISTS hosts (id TEXT PRIMARY KEY, value BLOB NOT NULL);
             CREATE TABLE IF NOT EXISTS host_values (
                 host TEXT NOT NULL, kind TEXT NOT NULL, key TEXT NOT NULL,
                 used_ms INTEGER NOT NULL, value BLOB NOT NULL,
                 PRIMARY KEY (host, kind, key));",
        )?;
        let mut cache = Self { db, cipher, reset_on_open: false };
        let canary: Option<Vec<u8>> =
            cache.db.query_row("SELECT value FROM meta WHERE name = 'canary'", [], |r| r.get(0)).optional()?;
        let schema: Option<i64> = cache
            .db
            .query_row("SELECT value FROM meta WHERE name = 'schema'", [], |r| r.get::<_, Vec<u8>>(0))
            .optional()?
            .and_then(|v| std::str::from_utf8(&v).ok().and_then(|s| s.parse().ok()));
        let readable = canary.as_deref().is_some_and(|sealed| cache.open_value(b"meta/canary", sealed).as_deref() == Some(CANARY));
        if canary.is_some() && (!readable || schema != Some(SCHEMA)) {
            log::warn!("the cache was sealed with another key or an older layout; emptying it");
            cache.clear()?;
            cache.reset_on_open = true;
        }
        if canary.is_none() || cache.reset_on_open {
            let sealed = cache.seal(b"meta/canary", CANARY)?;
            cache.db.execute("INSERT OR REPLACE INTO meta (name, value) VALUES ('canary', ?1)", params![sealed])?;
            cache
                .db
                .execute("INSERT OR REPLACE INTO meta (name, value) VALUES ('schema', ?1)", params![SCHEMA.to_string().into_bytes()])?;
        }
        Ok(cache)
    }

    /// Drops everything.
    pub fn clear(&mut self) -> Result<(), CacheError> {
        self.db.execute_batch("DELETE FROM meta; DELETE FROM hosts; DELETE FROM host_values;")?;
        Ok(())
    }

    fn seal(&self, aad: &[u8], plain: &[u8]) -> Result<Vec<u8>, CacheError> {
        let mut nonce = [0u8; 12];
        getrandom::fill(&mut nonce).map_err(|e| CacheError::Value(e.to_string()))?;
        let sealed = self
            .cipher
            .encrypt(Nonce::from_slice(&nonce), Payload { msg: plain, aad })
            .map_err(|_| CacheError::Value("sealing failed".into()))?;
        let mut out = Vec::with_capacity(12 + sealed.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&sealed);
        Ok(out)
    }

    fn open_value(&self, aad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
        if sealed.len() < 12 {
            return None;
        }
        let (nonce, body) = sealed.split_at(12);
        self.cipher.decrypt(Nonce::from_slice(nonce), Payload { msg: body, aad }).ok()
    }

    fn encode<T: Serialize>(&self, aad: &[u8], value: &T) -> Result<Vec<u8>, CacheError> {
        let plain = serde_json::to_vec(value).map_err(|e| CacheError::Value(e.to_string()))?;
        self.seal(aad, &plain)
    }

    fn decode<T: DeserializeOwned>(&self, aad: &[u8], sealed: &[u8]) -> Option<T> {
        let plain = self.open_value(aad, sealed)?;
        serde_json::from_slice(&plain).ok()
    }

    // ── Hosts ────────────────────────────────────────────────────────────

    pub fn put_host<T: Serialize>(&self, id: &str, host: &T) -> Result<(), CacheError> {
        let sealed = self.encode(format!("hosts/{id}").as_bytes(), host)?;
        self.db.execute("INSERT OR REPLACE INTO hosts (id, value) VALUES (?1, ?2)", params![id, sealed])?;
        Ok(())
    }

    /// Every host that unseals, in id order.
    pub fn hosts<T: DeserializeOwned>(&self) -> Result<Vec<T>, CacheError> {
        let mut stmt = self.db.prepare("SELECT id, value FROM hosts ORDER BY id")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (id, sealed) = row?;
            if let Some(host) = self.decode(format!("hosts/{id}").as_bytes(), &sealed) {
                out.push(host);
            }
        }
        Ok(out)
    }

    /// Forgets a host and everything cached for it.
    pub fn remove_host(&self, id: &str) -> Result<(), CacheError> {
        self.db.execute("DELETE FROM hosts WHERE id = ?1", params![id])?;
        self.db.execute("DELETE FROM host_values WHERE host = ?1", params![id])?;
        Ok(())
    }

    // ── Per-host values ──────────────────────────────────────────────────

    fn aad(host: &str, kind: &str, key: &str) -> Vec<u8> {
        format!("values/{host}/{kind}/{key}").into_bytes()
    }

    pub fn put<T: Serialize>(&self, host: &str, kind: &str, key: &str, value: &T) -> Result<(), CacheError> {
        let sealed = self.encode(&Self::aad(host, kind, key), value)?;
        self.db.execute(
            "INSERT OR REPLACE INTO host_values (host, kind, key, used_ms, value) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![host, kind, key, now_ms(), sealed],
        )?;
        Ok(())
    }

    pub fn get<T: DeserializeOwned>(&self, host: &str, kind: &str, key: &str) -> Result<Option<T>, CacheError> {
        let sealed: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT value FROM host_values WHERE host = ?1 AND kind = ?2 AND key = ?3",
                params![host, kind, key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(sealed.and_then(|s| self.decode(&Self::aad(host, kind, key), &s)))
    }

    /// Keeps only the `keep` most recently written values of `kind`.
    pub fn trim(&self, host: &str, kind: &str, keep: usize) -> Result<(), CacheError> {
        self.db.execute(
            "DELETE FROM host_values WHERE host = ?1 AND kind = ?2 AND key NOT IN (
                 SELECT key FROM host_values WHERE host = ?1 AND kind = ?2 ORDER BY used_ms DESC, rowid DESC LIMIT ?3)",
            params![host, kind, keep as i64],
        )?;
        Ok(())
    }

    /// The raw sealed bytes of every value, for tests that check nothing is
    /// stored in the clear.
    #[cfg(test)]
    pub(crate) fn raw_values(&self) -> Vec<Vec<u8>> {
        let mut stmt = self.db.prepare("SELECT value FROM host_values UNION ALL SELECT value FROM hosts").unwrap();
        stmt.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_sealed_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let key = [7u8; 32];
        {
            let cache = Cache::open(dir.path(), &key).unwrap();
            cache.put_host("h1", &serde_json::json!({"token": "very-secret-token"})).unwrap();
            cache.put("h1", "threads", "", &vec!["Fix the parser".to_owned()]).unwrap();
            for raw in cache.raw_values() {
                let text = String::from_utf8_lossy(&raw);
                assert!(!text.contains("very-secret-token") && !text.contains("Fix the parser"), "stored sealed");
            }
        }
        let cache = Cache::open(dir.path(), &key).unwrap();
        assert!(!cache.reset_on_open);
        let threads: Option<Vec<String>> = cache.get("h1", "threads", "").unwrap();
        assert_eq!(threads, Some(vec!["Fix the parser".to_owned()]));
        let hosts: Vec<serde_json::Value> = cache.hosts().unwrap();
        assert_eq!(hosts[0]["token"], "very-secret-token");
    }

    #[test]
    fn another_key_finds_an_empty_cache() {
        let dir = tempfile::tempdir().unwrap();
        Cache::open(dir.path(), &[1u8; 32]).unwrap().put("h1", "threads", "", &1).unwrap();
        let cache = Cache::open(dir.path(), &[2u8; 32]).unwrap();
        assert!(cache.reset_on_open);
        assert_eq!(cache.get::<i32>("h1", "threads", "").unwrap(), None);
        // And it works with the new key from then on.
        cache.put("h1", "threads", "", &2).unwrap();
        assert_eq!(Cache::open(dir.path(), &[2u8; 32]).unwrap().get::<i32>("h1", "threads", "").unwrap(), Some(2));
        assert!(matches!(Cache::in_memory(&[0u8; 16]), Err(CacheError::KeyLength(16))));
    }

    #[test]
    fn a_value_cannot_be_moved_to_another_row() {
        let cache = Cache::in_memory(&[3u8; 32]).unwrap();
        cache.put("h1", "timeline", "1", &"one").unwrap();
        // Copy thread 1's sealed value over thread 2's row.
        cache
            .db
            .execute(
                "INSERT INTO host_values (host, kind, key, used_ms, value)
                 SELECT host, kind, '2', used_ms, value FROM host_values WHERE key = '1'",
                [],
            )
            .unwrap();
        assert_eq!(cache.get::<String>("h1", "timeline", "2").unwrap(), None);
        assert_eq!(cache.get::<String>("h1", "timeline", "1").unwrap().as_deref(), Some("one"));
    }

    #[test]
    fn trimming_keeps_the_newest_and_removing_a_host_forgets_it() {
        let cache = Cache::in_memory(&[4u8; 32]).unwrap();
        for i in 0..5 {
            cache.put("h1", "timeline", &i.to_string(), &i).unwrap();
        }
        cache.put("h2", "timeline", "9", &9).unwrap();
        cache.trim("h1", "timeline", 2).unwrap();
        let kept: Vec<i32> = (0..5).filter_map(|i| cache.get("h1", "timeline", &i.to_string()).unwrap()).collect();
        assert_eq!(kept, vec![3, 4]);
        cache.put_host("h2", &"host two").unwrap();
        cache.remove_host("h2").unwrap();
        assert_eq!(cache.get::<i32>("h2", "timeline", "9").unwrap(), None);
        assert!(cache.hosts::<String>().unwrap().is_empty());
    }
}
