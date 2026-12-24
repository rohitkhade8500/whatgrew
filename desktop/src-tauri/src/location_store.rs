//! Separate, consent-gated local storage for authorized recurring-monitoring folder references.
//!
//! Privacy design:
//! - Kept completely separate from `snapshots.sqlite` aggregates.
//! - On Windows, paths are encrypted with user-scoped DPAPI (`CryptProtectData` /
//!   `CryptUnprotectData`, `CRYPTPROTECT_UI_FORBIDDEN`) inside the local app data directory.
//! - On Linux and macOS, reliable OS-protected persistent path storage is not wired yet, so
//!   authorized paths stay strictly in RAM for the current session and require reselection after
//!   restart. No fake encryption is claimed.
//! - Never created until explicit automatic-history consent is granted.
//! - Never silently swallows removal/persistence errors; failed cleanups stay retryable and
//!   never destroy unrelated valid remembered locations.
//! - Never echoes raw paths into logs, errors, IPC payloads, or exports.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[cfg(windows)]
use serde::{Deserialize, Serialize};

#[cfg(windows)]
const FILE_VERSION: u32 = 1;

#[cfg(windows)]
pub const PROTECTION_MODE: &str = "windows_dpapi";
#[cfg(not(windows))]
pub const PROTECTION_MODE: &str = "session_only";

pub const fn persistent_protection_available() -> bool {
    cfg!(windows)
}

#[cfg(windows)]
#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedLocationsFile {
    version: u32,
    protection: String,
    locations: HashMap<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocationStoreError {
    #[cfg(windows)]
    ProtectFailed,
    ReadFailed,
    WriteFailed,
    RemoveFailed,
    SymlinkRejected,
}

impl LocationStoreError {
    pub const fn message(self) -> &'static str {
        match self {
            #[cfg(windows)]
            Self::ProtectFailed => {
                "Could not protect the remembered folder reference on this system."
            }
            Self::ReadFailed => {
                "Remembered folder references could not be read. Reselect the folder to resume."
            }
            Self::WriteFailed => "Could not save the remembered folder reference.",
            Self::RemoveFailed => {
                "Could not remove the saved folder reference from disk. Monitoring is stopped; close other apps using app data and retry cleanup."
            }
            Self::SymlinkRejected => "Remembered location storage path is unsafe.",
        }
    }
}

/// Minimal filesystem seam enabling deterministic fault injection without OS ACL hacks.
pub trait LocationFs: Send + Sync {
    fn is_symlink(&self, path: &Path) -> io::Result<bool>;
    fn exists(&self, path: &Path) -> bool;
    #[cfg(windows)]
    fn read_to_string(&self, path: &Path) -> io::Result<String>;
    #[cfg(windows)]
    fn create_dir_all(&self, dir: &Path) -> io::Result<()>;
    #[cfg(windows)]
    fn write_bytes_synced(&self, path: &Path, bytes: &[u8]) -> io::Result<()>;
    #[cfg(windows)]
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn remove_file(&self, path: &Path) -> io::Result<()>;
}

struct RealLocationFs;

impl LocationFs for RealLocationFs {
    fn is_symlink(&self, path: &Path) -> io::Result<bool> {
        match fs::symlink_metadata(path) {
            Ok(meta) => Ok(meta.file_type().is_symlink()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(err),
        }
    }

    fn exists(&self, path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok()
    }

    #[cfg(windows)]
    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        fs::read_to_string(path)
    }

    #[cfg(windows)]
    fn create_dir_all(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)
    }

    #[cfg(windows)]
    fn write_bytes_synced(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        use std::io::Write;
        let mut file = fs::File::create(path)?;
        file.write_all(bytes)?;
        file.sync_all()
    }

    #[cfg(windows)]
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        }
    }
}

fn ensure_not_symlink(fs_ops: &dyn LocationFs, path: &Path) -> Result<(), LocationStoreError> {
    match fs_ops.is_symlink(path) {
        Ok(true) => Err(LocationStoreError::SymlinkRejected),
        Ok(false) => Ok(()),
        Err(_) => Err(LocationStoreError::ReadFailed),
    }
}

fn remove_if_present(fs_ops: &dyn LocationFs, path: &Path) -> Result<(), LocationStoreError> {
    ensure_not_symlink(fs_ops, path)?;
    if !fs_ops.exists(path) {
        return Ok(());
    }
    match fs_ops.remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(LocationStoreError::RemoveFailed),
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod dpapi {
    use std::ffi::c_void;
    use std::ptr;

    use super::LocationStoreError;

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    pub fn protect(plaintext: &[u8]) -> Result<Vec<u8>, LocationStoreError> {
        let len = u32::try_from(plaintext.len()).map_err(|_| LocationStoreError::ProtectFailed)?;
        let input = DataBlob {
            cb_data: len,
            pb_data: plaintext.as_ptr() as *mut u8,
        };
        let mut output = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        // SAFETY: `input` points to valid bytes for `len`; `output` is allocated by Windows
        // and copied + released with `LocalFree` immediately below.
        let ok = unsafe {
            CryptProtectData(
                &input,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 || output.pb_data.is_null() {
            return Err(LocationStoreError::ProtectFailed);
        }
        let slice = unsafe { std::slice::from_raw_parts(output.pb_data, output.cb_data as usize) };
        let result = slice.to_vec();
        unsafe {
            let _ = LocalFree(output.pb_data.cast());
        }
        Ok(result)
    }

    pub fn unprotect(ciphertext: &[u8]) -> Result<Vec<u8>, LocationStoreError> {
        let len = u32::try_from(ciphertext.len()).map_err(|_| LocationStoreError::ReadFailed)?;
        let input = DataBlob {
            cb_data: len,
            pb_data: ciphertext.as_ptr() as *mut u8,
        };
        let mut output = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        // SAFETY: `input` points to valid ciphertext bytes; `output` is freed with `LocalFree`.
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                ptr::null_mut(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 || output.pb_data.is_null() {
            return Err(LocationStoreError::ReadFailed);
        }
        let slice = unsafe { std::slice::from_raw_parts(output.pb_data, output.cb_data as usize) };
        let result = slice.to_vec();
        unsafe {
            let _ = LocalFree(output.pb_data.cast());
        }
        Ok(result)
    }
}

#[cfg(windows)]
fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(windows)]
fn hex_to_bytes(raw: &str) -> Option<Vec<u8>> {
    if raw.len() % 2 != 0 {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    for pair in bytes.chunks_exact(2) {
        out.push((nibble(pair[0])? << 4) | nibble(pair[1])?);
    }
    Some(out)
}

#[derive(Default)]
struct StoreState {
    ram: HashMap<String, PathBuf>,
    pending_removals: HashSet<String>,
    pending_clear_all: bool,
    last_cleanup_error: Option<LocationStoreError>,
}

/// Thread-safe store holding authorized recurring-scan folder paths outside SQLite.
pub struct LocationStore {
    file_path: PathBuf,
    fs_ops: Arc<dyn LocationFs>,
    state: Mutex<StoreState>,
}

impl LocationStore {
    /// Creates a lazy handle without touching disk.
    pub fn new(file_path: PathBuf) -> Self {
        Self {
            file_path,
            fs_ops: Arc::new(RealLocationFs),
            state: Mutex::new(StoreState::default()),
        }
    }

    #[cfg(all(test, windows))]
    pub fn with_fs(file_path: PathBuf, fs_ops: Arc<dyn LocationFs>) -> Self {
        Self {
            file_path,
            fs_ops,
            state: Mutex::new(StoreState::default()),
        }
    }

    pub fn protection_mode(&self) -> &'static str {
        PROTECTION_MODE
    }

    pub fn has_pending_cleanup(&self) -> bool {
        self.state
            .lock()
            .map(|s| s.pending_clear_all || !s.pending_removals.is_empty())
            .unwrap_or(false)
    }

    /// Loads DPAPI-protected paths on Windows into RAM. Does nothing if the file does not exist.
    pub fn load_persisted(&self) -> Result<(), LocationStoreError> {
        #[cfg(not(windows))]
        {
            Ok(())
        }
        #[cfg(windows)]
        {
            ensure_not_symlink(self.fs_ops.as_ref(), &self.file_path)?;
            if !self.fs_ops.exists(&self.file_path) {
                return Ok(());
            }
            let raw = self
                .fs_ops
                .read_to_string(&self.file_path)
                .map_err(|_| LocationStoreError::ReadFailed)?;
            let parsed: PersistedLocationsFile =
                serde_json::from_str(&raw).map_err(|_| LocationStoreError::ReadFailed)?;
            if parsed.version != FILE_VERSION || parsed.protection != PROTECTION_MODE {
                return Err(LocationStoreError::ReadFailed);
            }
            let mut decoded = HashMap::new();
            for (scope_id, hex_ct) in parsed.locations {
                let ct = hex_to_bytes(&hex_ct).ok_or(LocationStoreError::ReadFailed)?;
                let pt = dpapi::unprotect(&ct)?;
                let s = String::from_utf8(pt).map_err(|_| LocationStoreError::ReadFailed)?;
                let path = PathBuf::from(s);
                if path.is_absolute() {
                    decoded.insert(scope_id, path);
                }
            }
            let mut guard = self
                .state
                .lock()
                .map_err(|_| LocationStoreError::ReadFailed)?;
            guard.ram = decoded;
            Ok(())
        }
    }

    /// Reconciles retained locations against authoritative SQLite consent (`enabled = 1`).
    ///
    /// Never enables a monitor from file presence alone. Any stale reference not present in
    /// `authorized_scope_ids` is dropped from RAM immediately and persisted removal is retried;
    /// valid unrelated locations are preserved even if persistence fails.
    pub fn reconcile_with_authorized(
        &self,
        authorized_scope_ids: &HashSet<String>,
    ) -> Result<usize, LocationStoreError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| LocationStoreError::WriteFailed)?;
        let stale: Vec<String> = guard
            .ram
            .keys()
            .filter(|id| !authorized_scope_ids.contains(*id))
            .cloned()
            .collect();
        if stale.is_empty() && !guard.pending_clear_all && guard.pending_removals.is_empty() {
            return Ok(0);
        }
        for id in &stale {
            guard.ram.remove(id);
            guard.pending_removals.insert(id.clone());
        }
        if authorized_scope_ids.is_empty() && guard.ram.is_empty() {
            match remove_if_present(self.fs_ops.as_ref(), &self.file_path) {
                Ok(()) => {
                    guard.pending_removals.clear();
                    guard.pending_clear_all = false;
                    guard.last_cleanup_error = None;
                    return Ok(stale.len());
                }
                Err(err) => {
                    guard.pending_clear_all = true;
                    guard.last_cleanup_error = Some(err);
                    return Err(err);
                }
            }
        }
        #[cfg(windows)]
        {
            match self.write_locked(&guard.ram) {
                Ok(()) => {
                    guard.pending_removals.clear();
                    guard.pending_clear_all = false;
                    guard.last_cleanup_error = None;
                }
                Err(err) => {
                    guard.last_cleanup_error = Some(err);
                    return Err(err);
                }
            }
        }
        #[cfg(not(windows))]
        {
            guard.pending_removals.clear();
            guard.pending_clear_all = false;
            guard.last_cleanup_error = None;
        }
        Ok(stale.len())
    }

    pub fn get(&self, scope_id: &str) -> Option<PathBuf> {
        self.state.lock().ok()?.ram.get(scope_id).cloned()
    }

    pub fn has(&self, scope_id: &str) -> bool {
        self.state
            .lock()
            .map(|s| s.ram.contains_key(scope_id))
            .unwrap_or(false)
    }

    /// Persists (on Windows via DPAPI) or caches in RAM (on Linux/macOS) an explicitly authorized path.
    /// Rolls back the in-memory update if persistence fails so RAM and disk never diverge.
    pub fn set(&self, scope_id: &str, path: PathBuf) -> Result<(), LocationStoreError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| LocationStoreError::WriteFailed)?;
        let prev = guard.ram.insert(scope_id.to_string(), path);
        #[cfg(windows)]
        {
            if let Err(err) = self.write_locked(&guard.ram) {
                match prev {
                    Some(old) => {
                        guard.ram.insert(scope_id.to_string(), old);
                    }
                    None => {
                        guard.ram.remove(scope_id);
                    }
                }
                return Err(err);
            }
        }
        #[cfg(not(windows))]
        let _ = prev;
        guard.pending_removals.remove(scope_id);
        Ok(())
    }

    /// Removes one scope's retained folder reference (deletes file when empty).
    ///
    /// Immediately drops `scope_id` from RAM so it can no longer be used even if disk removal
    /// fails. Preserves all other valid remembered locations if persistence fails, and records
    /// a retryable pending cleanup error.
    pub fn remove(&self, scope_id: &str) -> Result<(), LocationStoreError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| LocationStoreError::RemoveFailed)?;
        let existed_in_ram = guard.ram.remove(scope_id).is_some();
        #[cfg(windows)]
        {
            if !existed_in_ram && !self.fs_ops.exists(&self.file_path) {
                guard.pending_removals.remove(scope_id);
                if guard.pending_removals.is_empty() && !guard.pending_clear_all {
                    guard.last_cleanup_error = None;
                }
                return Ok(());
            }
            match self.write_locked(&guard.ram) {
                Ok(()) => {
                    guard.pending_removals.remove(scope_id);
                    guard.pending_clear_all = false;
                    if guard.pending_removals.is_empty() {
                        guard.last_cleanup_error = None;
                    }
                    Ok(())
                }
                Err(_) => {
                    guard.pending_removals.insert(scope_id.to_string());
                    guard.last_cleanup_error = Some(LocationStoreError::RemoveFailed);
                    Err(LocationStoreError::RemoveFailed)
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = existed_in_ram;
            if guard.ram.is_empty() && self.fs_ops.exists(&self.file_path) {
                if let Err(err) = remove_if_present(self.fs_ops.as_ref(), &self.file_path) {
                    guard.pending_removals.insert(scope_id.to_string());
                    guard.last_cleanup_error = Some(err);
                    return Err(err);
                }
            }
            guard.pending_removals.remove(scope_id);
            if guard.pending_removals.is_empty() && !guard.pending_clear_all {
                guard.last_cleanup_error = None;
            }
            Ok(())
        }
    }

    /// Removes every retained folder reference and deletes the local file.
    /// Surfaces permission/lock errors instead of ignoring them; keeps cleanup retryable.
    pub fn clear_all(&self) -> Result<(), LocationStoreError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| LocationStoreError::RemoveFailed)?;
        guard.ram.clear();
        match remove_if_present(self.fs_ops.as_ref(), &self.file_path) {
            Ok(()) => {
                guard.pending_removals.clear();
                guard.pending_clear_all = false;
                guard.last_cleanup_error = None;
                Ok(())
            }
            Err(err) => {
                guard.pending_clear_all = true;
                guard.last_cleanup_error = Some(err);
                Err(err)
            }
        }
    }

    /// Retries any previously failed disk cleanup without touching unrelated valid entries.
    pub fn retry_pending_cleanup(&self) -> Result<(), LocationStoreError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| LocationStoreError::RemoveFailed)?;
        if !guard.pending_clear_all && guard.pending_removals.is_empty() {
            return Ok(());
        }
        if guard.pending_clear_all || guard.ram.is_empty() {
            match remove_if_present(self.fs_ops.as_ref(), &self.file_path) {
                Ok(()) => {
                    guard.pending_removals.clear();
                    guard.pending_clear_all = false;
                    guard.last_cleanup_error = None;
                    return Ok(());
                }
                Err(err) => {
                    guard.last_cleanup_error = Some(err);
                    return Err(err);
                }
            }
        }
        #[cfg(windows)]
        {
            match self.write_locked(&guard.ram) {
                Ok(()) => {
                    guard.pending_removals.clear();
                    guard.last_cleanup_error = None;
                    Ok(())
                }
                Err(_) => {
                    guard.last_cleanup_error = Some(LocationStoreError::RemoveFailed);
                    Err(LocationStoreError::RemoveFailed)
                }
            }
        }
        #[cfg(not(windows))]
        {
            guard.pending_removals.clear();
            guard.last_cleanup_error = None;
            Ok(())
        }
    }

    #[cfg(windows)]
    fn write_locked(&self, map: &HashMap<String, PathBuf>) -> Result<(), LocationStoreError> {
        ensure_not_symlink(self.fs_ops.as_ref(), &self.file_path)?;
        if map.is_empty() {
            return remove_if_present(self.fs_ops.as_ref(), &self.file_path);
        }
        if let Some(parent) = self.file_path.parent() {
            ensure_not_symlink(self.fs_ops.as_ref(), parent)?;
            self.fs_ops
                .create_dir_all(parent)
                .map_err(|_| LocationStoreError::WriteFailed)?;
        }
        let mut encrypted = HashMap::with_capacity(map.len());
        for (scope_id, path) in map {
            let utf8 = path.to_str().ok_or(LocationStoreError::ProtectFailed)?;
            let ct = dpapi::protect(utf8.as_bytes())?;
            encrypted.insert(scope_id.clone(), bytes_to_hex(&ct));
        }
        let payload = PersistedLocationsFile {
            version: FILE_VERSION,
            protection: PROTECTION_MODE.to_string(),
            locations: encrypted,
        };
        let json = serde_json::to_string(&payload).map_err(|_| LocationStoreError::WriteFailed)?;
        let tmp_path = self.file_path.with_extension("json.tmp");
        ensure_not_symlink(self.fs_ops.as_ref(), &tmp_path)?;
        self.fs_ops
            .write_bytes_synced(&tmp_path, json.as_bytes())
            .map_err(|_| LocationStoreError::WriteFailed)?;
        if self.fs_ops.rename(&tmp_path, &self.file_path).is_err() {
            let _ = self.fs_ops.remove_file(&tmp_path);
            return Err(LocationStoreError::WriteFailed);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    #[cfg(windows)]
    struct FaultyFs {
        inner: RealLocationFs,
        fail_write: AtomicBool,
        fail_rename: AtomicBool,
        fail_remove: AtomicBool,
        remove_err_kind: Mutex<io::ErrorKind>,
    }

    #[cfg(windows)]
    impl FaultyFs {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                inner: RealLocationFs,
                fail_write: AtomicBool::new(false),
                fail_rename: AtomicBool::new(false),
                fail_remove: AtomicBool::new(false),
                remove_err_kind: Mutex::new(io::ErrorKind::PermissionDenied),
            })
        }
    }

    #[cfg(windows)]
    impl LocationFs for FaultyFs {
        fn is_symlink(&self, path: &Path) -> io::Result<bool> {
            self.inner.is_symlink(path)
        }
        fn exists(&self, path: &Path) -> bool {
            self.inner.exists(path)
        }
        fn read_to_string(&self, path: &Path) -> io::Result<String> {
            self.inner.read_to_string(path)
        }
        fn create_dir_all(&self, dir: &Path) -> io::Result<()> {
            self.inner.create_dir_all(dir)
        }
        fn write_bytes_synced(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
            if self.fail_write.load(Ordering::SeqCst) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "injected write error",
                ));
            }
            self.inner.write_bytes_synced(path, bytes)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            if self.fail_rename.load(Ordering::SeqCst) {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "injected rename/lock error",
                ));
            }
            self.inner.rename(from, to)
        }
        fn remove_file(&self, path: &Path) -> io::Result<()> {
            if self.fail_remove.load(Ordering::SeqCst) {
                let kind = *self.remove_err_kind.lock().unwrap();
                return Err(io::Error::new(kind, "injected remove error"));
            }
            self.inner.remove_file(path)
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "whatgrew_m26_loc_{}_{}_{tag}",
            std::process::id(),
            nanos
        ))
    }

    #[test]
    fn location_store_lazy_and_protects_paths_without_plaintext() {
        let dir = temp_dir("lazy");
        let path = dir.join("monitored-locations.json");
        let store = LocationStore::new(path.clone());
        assert!(!path.exists());

        let secret = PathBuf::from(r"C:\Users\alice_secret_canary\Projects\demo");
        store.set("s-1", secret.clone()).unwrap();
        #[cfg(windows)]
        {
            assert!(path.exists());
            let raw = fs::read_to_string(&path).unwrap();
            assert!(!raw.contains("alice_secret_canary"));
            assert!(raw.contains("windows_dpapi"));

            let reloaded = LocationStore::new(path.clone());
            reloaded.load_persisted().unwrap();
            assert_eq!(reloaded.get("s-1"), Some(secret));
        }

        store.remove("s-1").unwrap();
        assert!(!store.has("s-1"));
        assert!(!path.exists());
        // Removing a missing file succeeds cleanly (idempotent).
        store.remove("s-1").unwrap();
        store.clear_all().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn p01_p02_fault_injection_preserves_valid_locations_and_retries_cleanly() {
        let dir = temp_dir("faults");
        let path = dir.join("monitored-locations.json");
        let ffs = FaultyFs::new();
        let store = LocationStore::with_fs(path.clone(), ffs.clone());

        let p1 = PathBuf::from(r"C:\synthetic\scope-one");
        let p2 = PathBuf::from(r"C:\synthetic\scope-two");

        // Write failure rolls back RAM and leaves disk absent.
        ffs.fail_write.store(true, Ordering::SeqCst);
        assert_eq!(
            store.set("s-1", p1.clone()),
            Err(LocationStoreError::WriteFailed)
        );
        assert!(!store.has("s-1"));
        assert!(!path.exists());
        ffs.fail_write.store(false, Ordering::SeqCst);

        // Save two independent scopes.
        store.set("s-1", p1.clone()).unwrap();
        store.set("s-2", p2.clone()).unwrap();

        // Interrupted replacement during removal of s-1:
        // s-1 leaves RAM, error surfaces, s-2 stays intact in RAM AND on disk!
        ffs.fail_rename.store(true, Ordering::SeqCst);
        assert_eq!(store.remove("s-1"), Err(LocationStoreError::RemoveFailed));
        assert!(!store.has("s-1"));
        assert!(store.has("s-2"));
        assert!(store.has_pending_cleanup());
        assert!(!path.with_extension("json.tmp").exists());

        // Reloading before retry still has s-2 and stale s-1 on disk; reconcile removes stale s-1!
        let restarted = LocationStore::with_fs(path.clone(), ffs.clone());
        restarted.load_persisted().unwrap();
        let mut auth = HashSet::new();
        auth.insert("s-2".to_string());
        // Still failing rename -> reconcile drops s-1 from RAM and surfaces RemoveFailed.
        assert_eq!(
            restarted.reconcile_with_authorized(&auth),
            Err(LocationStoreError::WriteFailed)
        );
        assert!(!restarted.has("s-1"));
        assert!(restarted.has("s-2"));

        // Restore FS and retry cleanup: s-1 removed, s-2 intact across restart!
        ffs.fail_rename.store(false, Ordering::SeqCst);
        store.retry_pending_cleanup().unwrap();
        assert!(!store.has_pending_cleanup());
        let after_retry = LocationStore::new(path.clone());
        after_retry.load_persisted().unwrap();
        assert!(!after_retry.has("s-1"));
        assert_eq!(after_retry.get("s-2"), Some(p2));

        // P01: permission failure on removing last location surfaces RemoveFailed.
        ffs.fail_remove.store(true, Ordering::SeqCst);
        *ffs.remove_err_kind.lock().unwrap() = io::ErrorKind::PermissionDenied;
        assert_eq!(store.remove("s-2"), Err(LocationStoreError::RemoveFailed));
        assert!(!store.has("s-2"));
        assert!(store.has_pending_cleanup());
        assert!(path.exists());

        // Locked file on clear_all also surfaces RemoveFailed.
        *ffs.remove_err_kind.lock().unwrap() = io::ErrorKind::Other;
        assert_eq!(store.clear_all(), Err(LocationStoreError::RemoveFailed));
        assert!(store.has_pending_cleanup());

        // P02: restore access and retry -> file deleted, restart cannot restore revoked scopes.
        ffs.fail_remove.store(false, Ordering::SeqCst);
        store.retry_pending_cleanup().unwrap();
        assert!(!store.has_pending_cleanup());
        assert!(!path.exists());

        let final_reload = LocationStore::new(path);
        final_reload.load_persisted().unwrap();
        assert!(!final_reload.has("s-1"));
        assert!(!final_reload.has("s-2"));
        let _ = fs::remove_dir_all(&dir);
    }
}
