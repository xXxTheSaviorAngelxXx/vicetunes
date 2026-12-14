//! Token persistence. The tokens file holds the refresh token and a cached access token, encrypted
//! with Windows DPAPI in the current-user scope: only the same Windows user on the same machine can
//! decrypt it. Nothing secret is ever written in plain text or logged.

use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

/// What we persist. `client_id` ties the tokens to the developer app that issued them, so changing
/// the Client ID in the config cannot present an old refresh token to a different app.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredTokens {
    pub client_id: String,
    pub access_token: String,
    /// Unix time (seconds) when the access token expires.
    pub expires_at: u64,
    pub refresh_token: String,
    pub scope: String,
}

// Never print tokens, even by accident through `{:?}`.
impl std::fmt::Debug for StoredTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredTokens")
            .field("client_id", &self.client_id)
            .field("expires_at", &self.expires_at)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("token file {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("cannot decrypt the token file (different Windows user, or the file is damaged): {0}")]
    Decrypt(String),
    #[error("token file is damaged: {0}")]
    Corrupt(String),
}

/// Where tokens live. Synchronous and tiny; callers hold it behind a lock.
pub trait TokenStore: Send + Sync {
    fn load(&self) -> Result<Option<StoredTokens>, StoreError>;
    fn save(&self, tokens: &StoredTokens) -> Result<(), StoreError>;
    fn clear(&self) -> Result<(), StoreError>;
}

/// `tokens.bin` in the app directory: DPAPI(JSON).
pub struct DpapiFileStore {
    path: PathBuf,
}

impl DpapiFileStore {
    pub fn new(dir: &Path) -> Self {
        Self {
            path: dir.join("tokens.bin"),
        }
    }
    #[cfg(test)]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl TokenStore for DpapiFileStore {
    fn load(&self) -> Result<Option<StoredTokens>, StoreError> {
        let blob = match std::fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(StoreError::Io {
                    path: self.path.clone(),
                    source,
                })
            }
        };
        let plain = dpapi::unprotect(&blob).map_err(StoreError::Decrypt)?;
        serde_json::from_slice(&plain)
            .map(Some)
            .map_err(|e| StoreError::Corrupt(e.to_string()))
    }

    fn save(&self, tokens: &StoredTokens) -> Result<(), StoreError> {
        let io_err = |source| StoreError::Io {
            path: self.path.clone(),
            source,
        };
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(io_err)?;
        }
        let json = serde_json::to_vec(tokens).map_err(|e| StoreError::Corrupt(e.to_string()))?;
        let blob = dpapi::protect(&json).map_err(StoreError::Decrypt)?;
        let tmp = self.path.with_extension("bin.tmp");
        std::fs::write(&tmp, blob).map_err(io_err)?;
        std::fs::rename(&tmp, &self.path).map_err(io_err)
    }

    fn clear(&self) -> Result<(), StoreError> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(StoreError::Io {
                path: self.path.clone(),
                source,
            }),
        }
    }
}

/// In-memory store for tests.
#[cfg(test)]
#[derive(Default)]
pub struct MemoryStore(pub std::sync::Mutex<Option<StoredTokens>>);

#[cfg(test)]
impl TokenStore for MemoryStore {
    fn load(&self) -> Result<Option<StoredTokens>, StoreError> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn save(&self, t: &StoredTokens) -> Result<(), StoreError> {
        *self.0.lock().unwrap() = Some(t.clone());
        Ok(())
    }
    fn clear(&self) -> Result<(), StoreError> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}

/// Windows DPAPI (CryptProtectData / CryptUnprotectData), current-user scope, no UI.
pub mod dpapi {
    use windows::core::w;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    /// Application-specific entropy: another program running as the same user must also know this
    /// string to decrypt the blob. It is not a secret, only a speed bump.
    const ENTROPY: &[u8] = b"ViceTunes token store v1";

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        }
    }

    /// Copy the output blob into a Vec and free the system allocation.
    ///
    /// # Safety
    /// `out` must have been filled by a successful DPAPI call (or be empty).
    unsafe fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        if out.pbData.is_null() {
            return Vec::new();
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
        v
    }

    pub fn protect(plain: &[u8]) -> Result<Vec<u8>, String> {
        let input = blob(plain);
        let entropy = blob(ENTROPY);
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: the blobs point at live slices for the duration of the call; `out` is
        // initialised by the API and freed in `take`.
        unsafe {
            CryptProtectData(
                &input,
                w!("ViceTunes"),
                Some(&entropy),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
            .map_err(|e| e.to_string())?;
            Ok(take(out))
        }
    }

    pub fn unprotect(cipher: &[u8]) -> Result<Vec<u8>, String> {
        let input = blob(cipher);
        let entropy = blob(ENTROPY);
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: as in `protect`.
        unsafe {
            CryptUnprotectData(
                &input,
                None,
                Some(&entropy),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
            .map_err(|e| e.to_string())?;
            Ok(take(out))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> StoredTokens {
        StoredTokens {
            client_id: "0123456789abcdef0123456789abcdef".into(),
            access_token: "ACCESS-SECRET-TOKEN".into(),
            expires_at: 1_800_000_000,
            refresh_token: "REFRESH-SECRET-TOKEN".into(),
            scope: "user-library-read".into(),
        }
    }

    #[test]
    fn dpapi_round_trip_and_not_plaintext() {
        let plain = b"hello refresh token \x00\xff binary";
        let cipher = dpapi::protect(plain).unwrap();
        assert_ne!(cipher, plain);
        assert!(!cipher.windows(5).any(|w| w == b"hello"));
        assert_eq!(dpapi::unprotect(&cipher).unwrap(), plain);
        // Empty input is legal too.
        assert_eq!(
            dpapi::unprotect(&dpapi::protect(b"").unwrap()).unwrap(),
            b""
        );
    }

    #[test]
    fn dpapi_rejects_garbage_and_tampering() {
        assert!(dpapi::unprotect(b"not a dpapi blob").is_err());
        let mut c = dpapi::protect(b"data").unwrap();
        let n = c.len();
        c[n - 3] ^= 0x55;
        assert!(dpapi::unprotect(&c).is_err());
    }

    #[test]
    fn file_store_round_trip() {
        let t = tempfile::tempdir().unwrap();
        let s = DpapiFileStore::new(t.path());
        assert_eq!(s.load().unwrap(), None);
        s.save(&sample()).unwrap();
        let raw = std::fs::read(s.path()).unwrap();
        let hay = String::from_utf8_lossy(&raw);
        assert!(!hay.contains("REFRESH-SECRET-TOKEN"));
        assert!(!hay.contains("refresh_token"));
        assert_eq!(s.load().unwrap(), Some(sample()));
        s.clear().unwrap();
        assert_eq!(s.load().unwrap(), None);
        s.clear().unwrap(); // clearing twice is fine
    }

    #[test]
    fn corrupt_file_is_an_error_not_a_panic() {
        let t = tempfile::tempdir().unwrap();
        let s = DpapiFileStore::new(t.path());
        std::fs::write(s.path(), b"garbage").unwrap();
        assert!(matches!(s.load(), Err(StoreError::Decrypt(_))));
    }

    #[test]
    fn debug_does_not_leak_tokens() {
        let d = format!("{:?}", sample());
        assert!(!d.contains("SECRET"));
    }
}
