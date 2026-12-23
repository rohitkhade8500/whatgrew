//! Lazy, privacy-preserving local SQLite storage for manual folder snapshots.
//!
//! Guarantees:
//! - Zero directory or database creation until explicit user consent (`H01`).
//! - Never stores absolute paths, raw OS file IDs, raw volume IDs, file names, lists, or contents.
//! - Stores a random 32-byte salt and salted SHA-256 `root_token` / `volume_token` digests.
//! - Stores every `u64` byte count as a canonical decimal `TEXT` string (never signed SQLite int).
//! - Uses `WAL` + `synchronous = FULL` + `foreign_keys = ON` + `IMMEDIATE` write transactions.
//! - Enforces monotonic `generation` checks inside write transactions (`H15`).
//! - Fails closed on unknown schema versions or corrupt databases without wiping user history.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use sha2::{Digest, Sha256};
use whatgrew::{ActivityRootInfo, SnapshotMeasurement};

use crate::snapshot_compare::{compare_snapshots, SnapshotComparison, SnapshotRecord};

pub const STORE_SCHEMA_VERSION: i64 = 2;
pub const MAX_MANUAL_SNAPSHOTS_PER_SCOPE: i64 = 100;
pub const MAX_AUTO_SNAPSHOTS_PER_SCOPE: i64 = 500;
pub const MAX_VOLUME_SAMPLES_PER_VOLUME: i64 = 10_000;
const MAX_HISTORY_SNAPSHOTS_QUERY: i64 = 1_000;
const MAX_LABEL_CHARS: usize = 64;
const SALT_BYTES_LEN: usize = 32;
const DAY_MS: i64 = 86_400_000;

const META_SALT_KEY: &str = "db_salt_hex";
const META_GENERATION_KEY: &str = "generation";
const META_AUTO_GENERATION_KEY: &str = "auto_generation";

/// Persisted monitoring preferences and status for one scope (never exposes raw paths).
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct MonitorScopeState {
    pub scope_id: String,
    pub consent_granted: bool,
    pub enabled: bool,
    pub paused: bool,
    pub retention_days: i64,
    pub consent_generation: u64,
    pub last_status: String,
    pub last_message: Option<String>,
    pub last_folder_run_ms: Option<i64>,
    pub last_volume_run_ms: Option<i64>,
    pub next_folder_due_ms: Option<i64>,
    pub next_volume_due_ms: Option<i64>,
    pub updated_ms: i64,
}

/// Lightweight volume-wide capacity sample kept strictly separate from folder snapshots.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct VolumeSampleRecord {
    pub id: i64,
    pub recorded_ms: i64,
    pub available_bytes: String,
    pub total_bytes: String,
}

/// Bounded time-range history query result for the interactive storage timeline.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct HistorySeriesPayload {
    pub scope_id: String,
    pub from_ms: i64,
    pub until_ms: i64,
    pub folder_snapshots: Vec<SnapshotRecord>,
    pub volume_samples: Vec<VolumeSampleRecord>,
    pub monitor: Option<MonitorScopeState>,
}

/// Saved location summary returned to the UI (never exposes paths, tokens, or OS IDs).
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SavedScopeSummary {
    pub scope_id: String,
    pub label: String,
    pub scope_description: String,
    pub created_ms: i64,
    pub updated_ms: i64,
    pub snapshot_count: u64,
    pub manual_snapshot_count: u64,
    pub auto_snapshot_count: u64,
    pub latest_snapshot: Option<SnapshotRecord>,
    pub previous_snapshot: Option<SnapshotRecord>,
    pub needs_folder_selection: bool,
    pub monitor: Option<MonitorScopeState>,
    pub has_retained_location: bool,
}

/// Active monitoring entry used by the Rust scheduler to resume on startup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveMonitorEntry {
    pub scope_id: String,
    pub root_token: String,
    pub volume_token: String,
    pub retention_days: i64,
    pub paused: bool,
    pub consent_generation: u64,
    pub last_folder_run_ms: Option<i64>,
    pub last_volume_run_ms: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotStoreError {
    ConsentRequired,
    InvalidLabel,
    ScopeNotFound,
    StaleGeneration,
    UnsupportedSchema,
    CorruptOrUnreadable,
    WriteFailed,
    SymlinkRejected,
}

impl SnapshotStoreError {
    pub const fn message(self) -> &'static str {
        match self {
            Self::ConsentRequired => "Explicit confirmation is required before saving a snapshot.",
            Self::InvalidLabel => "Enter a short folder label (1 to 64 characters).",
            Self::ScopeNotFound => "That saved location is no longer in snapshot history.",
            Self::StaleGeneration => {
                "Snapshot history was cleared while the scan ran; nothing was saved."
            }
            Self::UnsupportedSchema => {
                "Snapshot history was created by a newer version and was left untouched."
            }
            Self::CorruptOrUnreadable => {
                "Snapshot history could not be read and was left untouched."
            }
            Self::WriteFailed => {
                "Could not save the snapshot. Any previous baseline remains intact."
            }
            Self::SymlinkRejected => "Snapshot storage location is unsafe and was not opened.",
        }
    }
}

/// Sanitizes a user-approved short display label (strips path separators, colons, controls).
pub fn sanitize_scope_label(raw: &str) -> Result<String, SnapshotStoreError> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | ':'))
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_LABEL_CHARS)
        .collect();
    if cleaned.is_empty() {
        return Err(SnapshotStoreError::InvalidLabel);
    }
    Ok(cleaned)
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_to_32_bytes(raw: &str) -> Option<[u8; SALT_BYTES_LEN]> {
    if raw.len() != SALT_BYTES_LEN * 2 {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut out = [0u8; SALT_BYTES_LEN];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn salted_digest(salt: &[u8; SALT_BYTES_LEN], domain: &[u8], payload: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(salt);
    hasher.update(domain);
    hasher.update(payload);
    bytes_to_hex(&hasher.finalize())
}

fn compute_tokens(salt: &[u8; SALT_BYTES_LEN], root: &ActivityRootInfo) -> (String, String) {
    let root_token = salted_digest(salt, b"root:", &root.root_identity.to_hash_bytes());
    let vol_token = salted_digest(salt, b"vol:", root.volume_id.to_hash_bytes());
    (root_token, vol_token)
}

fn generate_random_salt() -> Result<[u8; SALT_BYTES_LEN], SnapshotStoreError> {
    let mut salt = [0u8; SALT_BYTES_LEN];
    getrandom::fill(&mut salt).map_err(|_| SnapshotStoreError::WriteFailed)?;
    Ok(salt)
}

fn generate_scope_id() -> Result<String, SnapshotStoreError> {
    let mut buf = [0u8; 8];
    getrandom::fill(&mut buf).map_err(|_| SnapshotStoreError::WriteFailed)?;
    Ok(format!("s-{}", bytes_to_hex(&buf)))
}

fn ensure_not_symlink(path: &Path) -> Result<(), SnapshotStoreError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(SnapshotStoreError::SymlinkRejected),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(SnapshotStoreError::CorruptOrUnreadable),
    }
}

fn apply_pragmas(conn: &Connection) -> Result<(), SnapshotStoreError> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = FULL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;",
    )
    .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)
}

fn check_existing_schema(conn: &mut Connection) -> Result<(), SnapshotStoreError> {
    let user_version: i64 = conn
        .query_row("PRAGMA user_version;", [], |row| row.get(0))
        .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
    if user_version > STORE_SCHEMA_VERSION {
        return Err(SnapshotStoreError::UnsupportedSchema);
    }
    if user_version != 1 && user_version != STORE_SCHEMA_VERSION {
        return Err(SnapshotStoreError::CorruptOrUnreadable);
    }
    let integrity: String = conn
        .query_row("PRAGMA quick_check(1);", [], |row| row.get(0))
        .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
    if integrity != "ok" {
        return Err(SnapshotStoreError::CorruptOrUnreadable);
    }
    let _salt = read_salt_from_conn(conn)?;
    let _gen = read_generation_from_conn(conn)?;
    if user_version == 1 {
        migrate_v1_to_v2_on_conn(conn)?;
    }
    let _auto_gen = read_auto_generation_from_conn(conn)?;
    Ok(())
}

/// Atomically migrates a verified v1 manual-snapshot database to v2 without enabling
/// recurring monitoring or altering existing manual snapshots (`A02`, `A18`).
pub(crate) fn migrate_v1_to_v2_on_conn(conn: &mut Connection) -> Result<(), SnapshotStoreError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
    tx.execute_batch(
        "ALTER TABLE snapshots ADD COLUMN origin TEXT NOT NULL DEFAULT 'manual' CHECK (origin IN ('manual', 'automatic'));
         CREATE TABLE IF NOT EXISTS monitor_scopes (
             scope_id TEXT PRIMARY KEY REFERENCES scopes(scope_id) ON DELETE CASCADE,
             consent_granted INTEGER NOT NULL DEFAULT 0 CHECK (consent_granted IN (0, 1)),
             enabled INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
             paused INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0, 1)),
             retention_days INTEGER NOT NULL DEFAULT 30 CHECK (retention_days IN (7, 30)),
             consent_generation INTEGER NOT NULL DEFAULT 0,
             last_status TEXT NOT NULL DEFAULT 'manual_only',
             last_message TEXT,
             last_folder_run_ms INTEGER,
             last_volume_run_ms INTEGER,
             next_folder_due_ms INTEGER,
             next_volume_due_ms INTEGER,
             updated_ms INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS volume_samples (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             volume_token TEXT NOT NULL,
             recorded_ms INTEGER NOT NULL,
             available_bytes TEXT NOT NULL,
             total_bytes TEXT NOT NULL,
             origin TEXT NOT NULL DEFAULT 'automatic' CHECK (origin IN ('automatic'))
         );
         CREATE INDEX IF NOT EXISTS idx_snapshots_scope_origin_time ON snapshots(scope_id, origin, finished_ms DESC);
         CREATE INDEX IF NOT EXISTS idx_volume_samples_token_time ON volume_samples(volume_token, recorded_ms DESC);",
    )
    .map_err(|_| SnapshotStoreError::WriteFailed)?;
    tx.execute(
        "INSERT OR IGNORE INTO store_meta (key, value) VALUES (?1, '0');",
        [META_AUTO_GENERATION_KEY],
    )
    .map_err(|_| SnapshotStoreError::WriteFailed)?;
    tx.execute_batch(&format!("PRAGMA user_version = {STORE_SCHEMA_VERSION};"))
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
    tx.commit().map_err(|_| SnapshotStoreError::WriteFailed)?;
    Ok(())
}

fn read_auto_generation_from_conn(conn: &Connection) -> Result<u64, SnapshotStoreError> {
    let raw: String = conn
        .query_row(
            "SELECT value FROM store_meta WHERE key = ?1;",
            [META_AUTO_GENERATION_KEY],
            |row| row.get(0),
        )
        .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
    raw.parse::<u64>()
        .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)
}

fn read_salt_from_conn(conn: &Connection) -> Result<[u8; SALT_BYTES_LEN], SnapshotStoreError> {
    let raw: String = conn
        .query_row(
            "SELECT value FROM store_meta WHERE key = ?1;",
            [META_SALT_KEY],
            |row| row.get(0),
        )
        .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
    hex_to_32_bytes(&raw).ok_or(SnapshotStoreError::CorruptOrUnreadable)
}

fn read_generation_from_conn(conn: &Connection) -> Result<u64, SnapshotStoreError> {
    let raw: String = conn
        .query_row(
            "SELECT value FROM store_meta WHERE key = ?1;",
            [META_GENERATION_KEY],
            |row| row.get(0),
        )
        .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
    raw.parse::<u64>()
        .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)
}

fn initialize_schema(conn: &Connection) -> Result<(), SnapshotStoreError> {
    let salt = generate_random_salt()?;
    let salt_hex = bytes_to_hex(&salt);
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS store_meta (
             key TEXT PRIMARY KEY,
             value TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS scopes (
             scope_id TEXT PRIMARY KEY,
             label TEXT NOT NULL,
             root_token TEXT NOT NULL,
             volume_token TEXT NOT NULL,
             scope_description TEXT NOT NULL,
             created_ms INTEGER NOT NULL,
             updated_ms INTEGER NOT NULL,
             UNIQUE(root_token, volume_token)
         );
         CREATE TABLE IF NOT EXISTS snapshots (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             scope_id TEXT NOT NULL REFERENCES scopes(scope_id) ON DELETE CASCADE,
             root_token TEXT NOT NULL,
             volume_token TEXT NOT NULL,
             schema_version INTEGER NOT NULL,
             policy_version INTEGER NOT NULL,
             allocation_metric TEXT NOT NULL,
             started_ms INTEGER NOT NULL,
             finished_ms INTEGER NOT NULL,
             complete INTEGER NOT NULL CHECK (complete IN (0, 1)),
             allocated_bytes TEXT,
             file_count INTEGER NOT NULL,
             entries_examined INTEGER NOT NULL,
             unreadable_dirs INTEGER NOT NULL,
             unreadable_files INTEGER NOT NULL,
             cloud_only_files INTEGER NOT NULL,
             skips_redirect INTEGER NOT NULL,
             skips_mount INTEGER NOT NULL,
             skips_other INTEGER NOT NULL,
             failure_reason TEXT,
             volume_available_bytes TEXT,
             volume_total_bytes TEXT,
             origin TEXT NOT NULL DEFAULT 'manual' CHECK (origin IN ('manual', 'automatic'))
         );
         CREATE TABLE IF NOT EXISTS monitor_scopes (
             scope_id TEXT PRIMARY KEY REFERENCES scopes(scope_id) ON DELETE CASCADE,
             consent_granted INTEGER NOT NULL DEFAULT 0 CHECK (consent_granted IN (0, 1)),
             enabled INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
             paused INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0, 1)),
             retention_days INTEGER NOT NULL DEFAULT 30 CHECK (retention_days IN (7, 30)),
             consent_generation INTEGER NOT NULL DEFAULT 0,
             last_status TEXT NOT NULL DEFAULT 'manual_only',
             last_message TEXT,
             last_folder_run_ms INTEGER,
             last_volume_run_ms INTEGER,
             next_folder_due_ms INTEGER,
             next_volume_due_ms INTEGER,
             updated_ms INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS volume_samples (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             volume_token TEXT NOT NULL,
             recorded_ms INTEGER NOT NULL,
             available_bytes TEXT NOT NULL,
             total_bytes TEXT NOT NULL,
             origin TEXT NOT NULL DEFAULT 'automatic' CHECK (origin IN ('automatic'))
         );
         CREATE INDEX IF NOT EXISTS idx_snapshots_scope_id ON snapshots(scope_id, id DESC);
         CREATE INDEX IF NOT EXISTS idx_snapshots_scope_origin_time ON snapshots(scope_id, origin, finished_ms DESC);
         CREATE INDEX IF NOT EXISTS idx_volume_samples_token_time ON volume_samples(volume_token, recorded_ms DESC);",
    )
    .map_err(|_| SnapshotStoreError::WriteFailed)?;
    conn.execute(
        "INSERT OR IGNORE INTO store_meta (key, value) VALUES (?1, ?2);",
        params![META_SALT_KEY, salt_hex],
    )
    .map_err(|_| SnapshotStoreError::WriteFailed)?;
    conn.execute(
        "INSERT OR IGNORE INTO store_meta (key, value) VALUES (?1, '0');",
        [META_GENERATION_KEY],
    )
    .map_err(|_| SnapshotStoreError::WriteFailed)?;
    conn.execute(
        "INSERT OR IGNORE INTO store_meta (key, value) VALUES (?1, '0');",
        [META_AUTO_GENERATION_KEY],
    )
    .map_err(|_| SnapshotStoreError::WriteFailed)?;
    conn.execute_batch(&format!("PRAGMA user_version = {STORE_SCHEMA_VERSION};"))
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
    Ok(())
}

fn map_snapshot_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SnapshotRecord> {
    let complete_int: i64 = row.get(10)?;
    Ok(SnapshotRecord {
        id: row.get(0)?,
        scope_id: row.get(1)?,
        scope_label: row.get(2)?,
        root_token: row.get(3)?,
        volume_token: row.get(4)?,
        schema_version: row.get::<_, i64>(5)? as u32,
        policy_version: row.get::<_, i64>(6)? as u32,
        allocation_metric: row.get(7)?,
        started_ms: row.get(8)?,
        finished_ms: row.get(9)?,
        complete: complete_int == 1,
        allocated_bytes: row.get(11)?,
        file_count: row.get::<_, i64>(12)?.max(0) as u64,
        entries_examined: row.get::<_, i64>(13)?.max(0) as u64,
        unreadable_dirs: row.get::<_, i64>(14)?.max(0) as u64,
        unreadable_files: row.get::<_, i64>(15)?.max(0) as u64,
        cloud_only_files: row.get::<_, i64>(16)?.max(0) as u64,
        skips_redirect: row.get::<_, i64>(17)?.max(0) as u64,
        skips_mount: row.get::<_, i64>(18)?.max(0) as u64,
        skips_other: row.get::<_, i64>(19)?.max(0) as u64,
        failure_reason: row.get(20)?,
        volume_available_bytes: row.get(21)?,
        volume_total_bytes: row.get(22)?,
        origin: row.get(23)?,
    })
}

const SNAPSHOT_SELECT_SQL: &str =
    "SELECT sn.id, sn.scope_id, sc.label, sn.root_token, sn.volume_token,
            sn.schema_version, sn.policy_version, sn.allocation_metric,
            sn.started_ms, sn.finished_ms, sn.complete, sn.allocated_bytes,
            sn.file_count, sn.entries_examined, sn.unreadable_dirs, sn.unreadable_files,
            sn.cloud_only_files, sn.skips_redirect, sn.skips_mount, sn.skips_other,
            sn.failure_reason, sn.volume_available_bytes, sn.volume_total_bytes, sn.origin
     FROM snapshots sn
     JOIN scopes sc ON sc.scope_id = sn.scope_id";

fn read_monitor_state_on_conn(
    conn: &Connection,
    scope_id: &str,
) -> Result<Option<MonitorScopeState>, SnapshotStoreError> {
    conn.query_row(
        "SELECT scope_id, consent_granted, enabled, paused, retention_days,
                consent_generation, last_status, last_message,
                last_folder_run_ms, last_volume_run_ms,
                next_folder_due_ms, next_volume_due_ms, updated_ms
         FROM monitor_scopes
         WHERE scope_id = ?1;",
        [scope_id],
        |row| {
            Ok(MonitorScopeState {
                scope_id: row.get(0)?,
                consent_granted: row.get::<_, i64>(1)? == 1,
                enabled: row.get::<_, i64>(2)? == 1,
                paused: row.get::<_, i64>(3)? == 1,
                retention_days: row.get(4)?,
                consent_generation: row.get::<_, i64>(5)?.max(0) as u64,
                last_status: row.get(6)?,
                last_message: row.get(7)?,
                last_folder_run_ms: row.get(8)?,
                last_volume_run_ms: row.get(9)?,
                next_folder_due_ms: row.get(10)?,
                next_volume_due_ms: row.get(11)?,
                updated_ms: row.get(12)?,
            })
        },
    )
    .optional()
    .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)
}

/// Request describing what to persist once a snapshot measurement completes.
pub enum SaveTarget<'a> {
    NewScope { label: &'a str, consented: bool },
    ExistingScope { scope_id: &'a str },
}

/// Outcome of verifying a reselected folder against an existing saved scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VerifyScopeMatch {
    Matched,
    Mismatch { reason: &'static str },
}

/// Thread-safe, lazy SQLite snapshot repository.
pub struct SnapshotStore {
    db_path: PathBuf,
    generation: AtomicU64,
    auto_generation: AtomicU64,
    io_lock: Mutex<()>,
}

impl SnapshotStore {
    /// Creates a store handle WITHOUT touching the filesystem or creating any database file.
    pub fn new(db_path: PathBuf) -> Self {
        let (initial_gen, initial_auto_gen) = if db_path.exists() {
            Self::read_initial_generations(&db_path).unwrap_or((0, 0))
        } else {
            (0, 0)
        };
        Self {
            db_path,
            generation: AtomicU64::new(initial_gen),
            auto_generation: AtomicU64::new(initial_auto_gen),
            io_lock: Mutex::new(()),
        }
    }

    fn read_initial_generations(path: &Path) -> Result<(u64, u64), SnapshotStoreError> {
        ensure_not_symlink(path)?;
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
        let user_version: i64 = conn
            .query_row("PRAGMA user_version;", [], |row| row.get(0))
            .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
        if user_version != 1 && user_version != STORE_SCHEMA_VERSION {
            return Err(SnapshotStoreError::UnsupportedSchema);
        }
        let g = read_generation_from_conn(&conn)?;
        let ag = if user_version == 1 {
            0
        } else {
            read_auto_generation_from_conn(&conn).unwrap_or(0)
        };
        Ok((g, ag))
    }

    pub fn current_generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn current_auto_generation(&self) -> u64 {
        self.auto_generation.load(Ordering::Acquire)
    }

    /// Immediately advances the in-memory generation so pending writes abort before committing.
    pub fn bump_memory_generation(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Immediately advances the in-memory automatic history generation so revoked/cleared
    /// automatic scans abort before committing (`A15`, `A16`).
    pub fn bump_memory_auto_generation(&self) -> u64 {
        self.auto_generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn open_existing_checked(&self) -> Result<Connection, SnapshotStoreError> {
        ensure_not_symlink(&self.db_path)?;
        let mut conn =
            Connection::open_with_flags(&self.db_path, OpenFlags::SQLITE_OPEN_READ_WRITE)
                .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
        apply_pragmas(&conn)?;
        check_existing_schema(&mut conn)?;
        Ok(conn)
    }

    fn open_or_create_for_consent(&self) -> Result<Connection, SnapshotStoreError> {
        if self.db_path.exists() {
            return self.open_existing_checked();
        }
        if let Some(parent) = self.db_path.parent() {
            ensure_not_symlink(parent)?;
            fs::create_dir_all(parent).map_err(|_| SnapshotStoreError::WriteFailed)?;
        }
        ensure_not_symlink(&self.db_path)?;
        let mut conn = Connection::open_with_flags(
            &self.db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        apply_pragmas(&conn)?;
        let user_version: i64 = conn
            .query_row("PRAGMA user_version;", [], |row| row.get(0))
            .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
        if user_version == 0 {
            initialize_schema(&conn)?;
        } else {
            check_existing_schema(&mut conn)?;
        }
        Ok(conn)
    }

    /// Lists all saved scopes without creating a database when none exists.
    pub fn list_scopes(&self) -> Result<Vec<SavedScopeSummary>, SnapshotStoreError> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
        if !self.db_path.exists() {
            return Ok(Vec::new());
        }
        let conn = self.open_existing_checked()?;
        let mut stmt = conn
            .prepare(
                "SELECT scope_id, label, scope_description, created_ms, updated_ms
                 FROM scopes
                 ORDER BY updated_ms DESC, scope_id ASC;",
            )
            .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            })
            .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;

        let mut out = Vec::new();
        for item in rows {
            let (scope_id, label, scope_description, created_ms, updated_ms) =
                item.map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
            let snapshot_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM snapshots WHERE scope_id = ?1;",
                    [&scope_id],
                    |row| row.get(0),
                )
                .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
            let manual_snapshot_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM snapshots WHERE scope_id = ?1 AND origin = 'manual';",
                    [&scope_id],
                    |row| row.get(0),
                )
                .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
            let auto_snapshot_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM snapshots WHERE scope_id = ?1 AND origin = 'automatic';",
                    [&scope_id],
                    |row| row.get(0),
                )
                .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
            let monitor = read_monitor_state_on_conn(&conn, &scope_id)?;
            let recent = list_snapshots_on_conn(&conn, &scope_id, 2)?;
            let latest_snapshot = recent.first().cloned();
            let previous_snapshot = recent.get(1).cloned();
            out.push(SavedScopeSummary {
                scope_id,
                label,
                scope_description,
                created_ms,
                updated_ms,
                snapshot_count: snapshot_count.max(0) as u64,
                manual_snapshot_count: manual_snapshot_count.max(0) as u64,
                auto_snapshot_count: auto_snapshot_count.max(0) as u64,
                latest_snapshot,
                previous_snapshot,
                needs_folder_selection: true,
                monitor,
                has_retained_location: false,
            });
        }
        Ok(out)
    }

    /// Lists persisted snapshots for `scope_id`, newest first (bounded).
    pub fn list_snapshots(
        &self,
        scope_id: &str,
    ) -> Result<Vec<SnapshotRecord>, SnapshotStoreError> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
        if !self.db_path.exists() {
            return Ok(Vec::new());
        }
        let conn = self.open_existing_checked()?;
        list_snapshots_on_conn(
            &conn,
            scope_id,
            MAX_MANUAL_SNAPSHOTS_PER_SCOPE + MAX_AUTO_SNAPSHOTS_PER_SCOPE,
        )
    }

    /// Compares two saved snapshots by ID (defaults to latest vs immediately preceding).
    pub fn compare_scope(
        &self,
        scope_id: &str,
        previous_id: Option<i64>,
        current_id: Option<i64>,
    ) -> Result<Option<SnapshotComparison>, SnapshotStoreError> {
        let list = self.list_snapshots(scope_id)?;
        if list.len() < 2 {
            return Ok(None);
        }
        let current = match current_id {
            Some(id) => list.iter().find(|s| s.id == id).cloned(),
            None => list.first().cloned(),
        };
        let previous = match previous_id {
            Some(id) => list.iter().find(|s| s.id == id).cloned(),
            None => {
                let curr_id = current.as_ref().map(|c| c.id);
                list.iter().find(|s| Some(s.id) != curr_id).cloned()
            }
        };
        match (previous, current) {
            (Some(prev), Some(curr)) => Ok(Some(compare_snapshots(prev, curr))),
            _ => Ok(None),
        }
    }

    /// Verifies that a reselected folder matches the stored salted SHA-256 tokens for `scope_id`.
    pub fn verify_root_matches_scope(
        &self,
        scope_id: &str,
        root: &ActivityRootInfo,
    ) -> Result<VerifyScopeMatch, SnapshotStoreError> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
        if !self.db_path.exists() {
            return Err(SnapshotStoreError::ScopeNotFound);
        }
        let conn = self.open_existing_checked()?;
        let salt = read_salt_from_conn(&conn)?;
        let row: Option<(String, String)> = conn
            .query_row(
                "SELECT root_token, volume_token FROM scopes WHERE scope_id = ?1;",
                [scope_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
        let Some((expected_root, expected_vol)) = row else {
            return Err(SnapshotStoreError::ScopeNotFound);
        };
        let (actual_root, actual_vol) = compute_tokens(&salt, root);
        if actual_vol != expected_vol {
            return Ok(VerifyScopeMatch::Mismatch {
                reason: "The selected folder is on a different volume than the saved baseline.",
            });
        }
        if actual_root != expected_root {
            return Ok(VerifyScopeMatch::Mismatch {
                reason: "The selected folder has a different identity than the saved baseline (it may have been renamed or replaced).",
            });
        }
        Ok(VerifyScopeMatch::Matched)
    }

    /// Atomically persists a snapshot after verifying consent and `captured_generation` (`H15`).
    ///
    /// On failure, rolls back cleanly so any previous baseline remains usable (`H07`).
    pub fn save_snapshot(
        &self,
        target: SaveTarget<'_>,
        root: &ActivityRootInfo,
        measurement: &SnapshotMeasurement,
        captured_generation: u64,
    ) -> Result<(String, SnapshotRecord), SnapshotStoreError> {
        if let SaveTarget::NewScope {
            consented: false, ..
        } = target
        {
            return Err(SnapshotStoreError::ConsentRequired);
        }
        if self.current_generation() != captured_generation {
            return Err(SnapshotStoreError::StaleGeneration);
        }

        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
        if self.current_generation() != captured_generation {
            return Err(SnapshotStoreError::StaleGeneration);
        }

        let mut conn = self.open_or_create_for_consent()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| SnapshotStoreError::WriteFailed)?;

        let db_gen = read_generation_from_conn(&tx)?;
        if self.current_generation() != captured_generation || db_gen != captured_generation {
            return Err(SnapshotStoreError::StaleGeneration);
        }
        let salt = read_salt_from_conn(&tx)?;
        let (root_token, volume_token) = compute_tokens(&salt, root);

        let scope_id = match target {
            SaveTarget::NewScope { label, .. } => {
                let safe_label = sanitize_scope_label(label)?;
                let existing: Option<String> = tx
                    .query_row(
                        "SELECT scope_id FROM scopes WHERE root_token = ?1 AND volume_token = ?2;",
                        params![root_token, volume_token],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|_| SnapshotStoreError::WriteFailed)?;
                if let Some(id) = existing {
                    tx.execute(
                        "UPDATE scopes SET label = ?1, updated_ms = ?2 WHERE scope_id = ?3;",
                        params![safe_label, measurement.finished_ms, id],
                    )
                    .map_err(|_| SnapshotStoreError::WriteFailed)?;
                    id
                } else {
                    let new_id = generate_scope_id()?;
                    tx.execute(
                        "INSERT INTO scopes (scope_id, label, root_token, volume_token, scope_description, created_ms, updated_ms)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6);",
                        params![
                            new_id,
                            safe_label,
                            root_token,
                            volume_token,
                            root.scope_description,
                            measurement.finished_ms,
                        ],
                    )
                    .map_err(|_| SnapshotStoreError::WriteFailed)?;
                    new_id
                }
            }
            SaveTarget::ExistingScope { scope_id } => {
                let exists: Option<i64> = tx
                    .query_row(
                        "SELECT 1 FROM scopes WHERE scope_id = ?1;",
                        [scope_id],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|_| SnapshotStoreError::WriteFailed)?;
                if exists.is_none() {
                    return Err(SnapshotStoreError::StaleGeneration);
                }
                tx.execute(
                    "UPDATE scopes SET updated_ms = ?1 WHERE scope_id = ?2;",
                    params![measurement.finished_ms, scope_id],
                )
                .map_err(|_| SnapshotStoreError::WriteFailed)?;
                scope_id.to_string()
            }
        };

        let allocated_text = if measurement.complete {
            Some(
                measurement
                    .allocated_bytes
                    .ok_or(SnapshotStoreError::WriteFailed)?
                    .to_string(),
            )
        } else {
            None
        };
        let (vol_avail, vol_total) = match measurement.volume_space {
            Some(vs) => (
                Some(vs.available_bytes.to_string()),
                Some(vs.total_bytes.to_string()),
            ),
            None => (None, None),
        };
        let failure_str = measurement.failure_reason.map(|r| r.as_str().to_string());

        tx.execute(
            "INSERT INTO snapshots (
                 scope_id, root_token, volume_token, schema_version, policy_version,
                 allocation_metric, started_ms, finished_ms, complete, allocated_bytes,
                 file_count, entries_examined, unreadable_dirs, unreadable_files,
                 cloud_only_files, skips_redirect, skips_mount, skips_other,
                 failure_reason, volume_available_bytes, volume_total_bytes
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21);",
            params![
                scope_id,
                root_token,
                volume_token,
                i64::from(measurement.schema_version),
                i64::from(measurement.policy_version),
                measurement.allocation_metric,
                measurement.started_ms,
                measurement.finished_ms,
                i64::from(u8::from(measurement.complete)),
                allocated_text,
                measurement.file_count as i64,
                measurement.entries_examined as i64,
                measurement.unreadable_dirs as i64,
                measurement.unreadable_files as i64,
                measurement.cloud_only_files as i64,
                measurement.skips_redirect as i64,
                measurement.skips_mount as i64,
                measurement.skips_other as i64,
                failure_str,
                vol_avail,
                vol_total,
            ],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        let row_id = tx.last_insert_rowid();

        // Enforce bounded MANUAL retention strictly without touching automatic snapshots.
        tx.execute(
            "DELETE FROM snapshots
             WHERE scope_id = ?1
               AND origin = 'manual'
               AND id NOT IN (
                   SELECT id FROM snapshots
                   WHERE scope_id = ?1 AND origin = 'manual'
                   ORDER BY id DESC LIMIT ?2
               );",
            params![scope_id, MAX_MANUAL_SNAPSHOTS_PER_SCOPE],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;

        let sql = format!("{SNAPSHOT_SELECT_SQL} WHERE sn.id = ?1;");
        let record = tx
            .query_row(&sql, [row_id], map_snapshot_row)
            .map_err(|_| SnapshotStoreError::WriteFailed)?;

        tx.commit().map_err(|_| SnapshotStoreError::WriteFailed)?;
        Ok((scope_id, record))
    }

    /// Enables recurring monitoring for an existing scope only after explicit consent (`A03`).
    pub fn enable_monitoring(
        &self,
        scope_id: &str,
        retention_days: i64,
        consented: bool,
        now_ms: i64,
    ) -> Result<(u64, u64, String), SnapshotStoreError> {
        if !consented {
            return Err(SnapshotStoreError::ConsentRequired);
        }
        let valid_days = if retention_days == 7 { 7 } else { 30 };
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        if !self.db_path.exists() {
            return Err(SnapshotStoreError::ScopeNotFound);
        }
        let mut conn = self.open_existing_checked()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        let vol_token: Option<String> = tx
            .query_row(
                "SELECT volume_token FROM scopes WHERE scope_id = ?1;",
                [scope_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        let Some(volume_token) = vol_token else {
            return Err(SnapshotStoreError::ScopeNotFound);
        };
        let prev_consent_gen: i64 = tx
            .query_row(
                "SELECT consent_generation FROM monitor_scopes WHERE scope_id = ?1;",
                [scope_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| SnapshotStoreError::WriteFailed)?
            .unwrap_or(0);
        let next_consent_gen = prev_consent_gen.saturating_add(1) as u64;
        tx.execute(
            "INSERT INTO monitor_scopes (
                 scope_id, consent_granted, enabled, paused, retention_days,
                 consent_generation, last_status, last_message, updated_ms
             ) VALUES (?1, 1, 1, 0, ?2, ?3, 'waiting', NULL, ?4)
             ON CONFLICT(scope_id) DO UPDATE SET
                 consent_granted = 1,
                 enabled = 1,
                 paused = 0,
                 retention_days = excluded.retention_days,
                 consent_generation = excluded.consent_generation,
                 last_status = 'waiting',
                 last_message = NULL,
                 updated_ms = excluded.updated_ms;",
            params![scope_id, valid_days, next_consent_gen as i64, now_ms],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        let auto_gen = read_auto_generation_from_conn(&tx)?;
        tx.commit().map_err(|_| SnapshotStoreError::WriteFailed)?;
        self.auto_generation.store(auto_gen, Ordering::Release);
        Ok((auto_gen, next_consent_gen, volume_token))
    }

    /// Lists all scopes with persisted automatic monitoring consent (`enabled = 1`).
    pub fn list_active_monitors(&self) -> Result<Vec<ActiveMonitorEntry>, SnapshotStoreError> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
        if !self.db_path.exists() {
            return Ok(Vec::new());
        }
        let conn = self.open_existing_checked()?;
        let mut stmt = conn
            .prepare(
                "SELECT m.scope_id, s.root_token, s.volume_token, m.retention_days,
                        m.paused, m.consent_generation, m.last_folder_run_ms, m.last_volume_run_ms
                 FROM monitor_scopes m
                 JOIN scopes s ON s.scope_id = m.scope_id
                 WHERE m.enabled = 1 AND m.consent_granted = 1;",
            )
            .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(ActiveMonitorEntry {
                    scope_id: r.get(0)?,
                    root_token: r.get(1)?,
                    volume_token: r.get(2)?,
                    retention_days: r.get(3)?,
                    paused: r.get::<_, i64>(4)? == 1,
                    consent_generation: r.get::<_, i64>(5)?.max(0) as u64,
                    last_folder_run_ms: r.get(6)?,
                    last_volume_run_ms: r.get(7)?,
                })
            })
            .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?);
        }
        Ok(out)
    }

    pub fn set_monitoring_paused(
        &self,
        scope_id: &str,
        paused: bool,
        now_ms: i64,
    ) -> Result<(), SnapshotStoreError> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        if !self.db_path.exists() {
            return Err(SnapshotStoreError::ScopeNotFound);
        }
        let conn = self.open_existing_checked()?;
        let status = if paused { "paused" } else { "active" };
        conn.execute(
            "UPDATE monitor_scopes
             SET paused = ?1, last_status = ?2, updated_ms = ?3
             WHERE scope_id = ?4 AND enabled = 1;",
            params![i64::from(u8::from(paused)), status, now_ms, scope_id],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        Ok(())
    }

    pub fn set_monitoring_retention(
        &self,
        scope_id: &str,
        retention_days: i64,
        now_ms: i64,
    ) -> Result<(), SnapshotStoreError> {
        if retention_days != 7 && retention_days != 30 {
            return Err(SnapshotStoreError::InvalidLabel);
        }
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        if !self.db_path.exists() {
            return Ok(());
        }
        let mut conn = self.open_existing_checked()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        tx.execute(
            "UPDATE monitor_scopes SET retention_days = ?1, updated_ms = ?2 WHERE scope_id = ?3;",
            params![retention_days, now_ms, scope_id],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        prune_automatic_on_tx(&tx, now_ms)?;
        tx.commit().map_err(|_| SnapshotStoreError::WriteFailed)?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_monitor_status(
        &self,
        scope_id: &str,
        status: &str,
        message: Option<&str>,
        last_folder_run_ms: Option<i64>,
        last_volume_run_ms: Option<i64>,
        next_folder_due_ms: Option<i64>,
        next_volume_due_ms: Option<i64>,
        now_ms: i64,
    ) -> Result<(), SnapshotStoreError> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        if !self.db_path.exists() {
            return Ok(());
        }
        let conn = self.open_existing_checked()?;
        conn.execute(
            "UPDATE monitor_scopes
             SET last_status = ?1,
                 last_message = ?2,
                 last_folder_run_ms = COALESCE(?3, last_folder_run_ms),
                 last_volume_run_ms = COALESCE(?4, last_volume_run_ms),
                 next_folder_due_ms = ?5,
                 next_volume_due_ms = ?6,
                 updated_ms = ?7
             WHERE scope_id = ?8 AND enabled = 1;",
            params![
                status,
                message,
                last_folder_run_ms,
                last_volume_run_ms,
                next_folder_due_ms,
                next_volume_due_ms,
                now_ms,
                scope_id
            ],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        Ok(())
    }

    /// Stops automatic monitoring and revokes consent while preserving manual snapshots (`A15`).
    /// Also runs retention pruning immediately so expired rows are dropped promptly.
    pub fn stop_monitoring(&self, scope_id: &str, now_ms: i64) -> Result<(), SnapshotStoreError> {
        let next_auto = self.bump_memory_auto_generation();
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        if !self.db_path.exists() {
            return Ok(());
        }
        let mut conn = self.open_existing_checked()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        tx.execute(
            "UPDATE monitor_scopes
             SET consent_granted = 0,
                 enabled = 0,
                 paused = 0,
                 consent_generation = consent_generation + 1,
                 last_status = 'manual_only',
                 last_message = NULL,
                 next_folder_due_ms = NULL,
                 next_volume_due_ms = NULL,
                 updated_ms = ?1
             WHERE scope_id = ?2;",
            params![now_ms, scope_id],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        let db_auto = read_auto_generation_from_conn(&tx)?
            .saturating_add(1)
            .max(next_auto);
        tx.execute(
            "UPDATE store_meta SET value = ?1 WHERE key = ?2;",
            params![db_auto.to_string(), META_AUTO_GENERATION_KEY],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        prune_automatic_on_tx(&tx, now_ms)?;
        tx.commit().map_err(|_| SnapshotStoreError::WriteFailed)?;
        self.auto_generation.store(db_auto, Ordering::Release);
        Ok(())
    }

    /// Commits an automatic complete folder snapshot ONLY if consent, scope identity, and
    /// both generation guards remain valid inside the write transaction (`A15`, `A16`).
    #[allow(clippy::too_many_arguments)]
    pub fn save_auto_snapshot(
        &self,
        scope_id: &str,
        root: &ActivityRootInfo,
        measurement: &SnapshotMeasurement,
        captured_auto_gen: u64,
        captured_consent_gen: u64,
        now_ms: i64,
    ) -> Result<SnapshotRecord, SnapshotStoreError> {
        if self.current_auto_generation() != captured_auto_gen {
            return Err(SnapshotStoreError::StaleGeneration);
        }
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        if !self.db_path.exists() {
            return Err(SnapshotStoreError::StaleGeneration);
        }
        let mut conn = self.open_existing_checked()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| SnapshotStoreError::WriteFailed)?;

        let db_auto = read_auto_generation_from_conn(&tx)?;
        if self.current_auto_generation() != captured_auto_gen || db_auto != captured_auto_gen {
            return Err(SnapshotStoreError::StaleGeneration);
        }
        let row: Option<(i64, i64, i64, i64)> = tx
            .query_row(
                "SELECT enabled, consent_granted, paused, consent_generation
                 FROM monitor_scopes WHERE scope_id = ?1;",
                [scope_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        match row {
            Some((1, 1, 0, cg)) if cg.max(0) as u64 == captured_consent_gen => {}
            _ => return Err(SnapshotStoreError::StaleGeneration),
        }

        let salt = read_salt_from_conn(&tx)?;
        let (root_token, volume_token) = compute_tokens(&salt, root);
        let expected: Option<(String, String)> = tx
            .query_row(
                "SELECT root_token, volume_token FROM scopes WHERE scope_id = ?1;",
                [scope_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        match expected {
            Some((er, ev)) if er == root_token && ev == volume_token => {}
            _ => return Err(SnapshotStoreError::StaleGeneration),
        }

        let allocated_text = if measurement.complete {
            Some(
                measurement
                    .allocated_bytes
                    .ok_or(SnapshotStoreError::WriteFailed)?
                    .to_string(),
            )
        } else {
            None
        };
        let (vol_avail, vol_total) = match measurement.volume_space {
            Some(vs) => (
                Some(vs.available_bytes.to_string()),
                Some(vs.total_bytes.to_string()),
            ),
            None => (None, None),
        };
        let failure_str = measurement.failure_reason.map(|r| r.as_str().to_string());

        tx.execute(
            "INSERT INTO snapshots (
                 scope_id, root_token, volume_token, schema_version, policy_version,
                 allocation_metric, started_ms, finished_ms, complete, allocated_bytes,
                 file_count, entries_examined, unreadable_dirs, unreadable_files,
                 cloud_only_files, skips_redirect, skips_mount, skips_other,
                 failure_reason, volume_available_bytes, volume_total_bytes, origin
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, 'automatic');",
            params![
                scope_id,
                root_token,
                volume_token,
                i64::from(measurement.schema_version),
                i64::from(measurement.policy_version),
                measurement.allocation_metric,
                measurement.started_ms,
                measurement.finished_ms,
                i64::from(u8::from(measurement.complete)),
                allocated_text,
                measurement.file_count as i64,
                measurement.entries_examined as i64,
                measurement.unreadable_dirs as i64,
                measurement.unreadable_files as i64,
                measurement.cloud_only_files as i64,
                measurement.skips_redirect as i64,
                measurement.skips_mount as i64,
                measurement.skips_other as i64,
                failure_str,
                vol_avail,
                vol_total,
            ],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        let row_id = tx.last_insert_rowid();

        tx.execute(
            "UPDATE monitor_scopes SET last_folder_run_ms = ?1, last_status = ?2, last_message = ?3, updated_ms = ?1 WHERE scope_id = ?4;",
            params![
                measurement.finished_ms,
                if measurement.complete { "active" } else { "incomplete" },
                measurement.failure_reason.map(|r| r.message()),
                scope_id
            ],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;

        prune_automatic_on_tx(&tx, now_ms)?;

        let sql = format!("{SNAPSHOT_SELECT_SQL} WHERE sn.id = ?1;");
        let record = tx
            .query_row(&sql, [row_id], map_snapshot_row)
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        tx.commit().map_err(|_| SnapshotStoreError::WriteFailed)?;
        Ok(record)
    }

    /// Stores one deduplicated automatic volume-space reading (`A04`, `A19`).
    pub fn save_volume_sample(
        &self,
        volume_token: &str,
        available_bytes: u64,
        total_bytes: u64,
        recorded_ms: i64,
        captured_auto_gen: u64,
        now_ms: i64,
    ) -> Result<(), SnapshotStoreError> {
        if available_bytes > total_bytes {
            return Err(SnapshotStoreError::WriteFailed);
        }
        if self.current_auto_generation() != captured_auto_gen {
            return Err(SnapshotStoreError::StaleGeneration);
        }
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        if !self.db_path.exists() {
            return Err(SnapshotStoreError::StaleGeneration);
        }
        let mut conn = self.open_existing_checked()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        let db_auto = read_auto_generation_from_conn(&tx)?;
        if self.current_auto_generation() != captured_auto_gen || db_auto != captured_auto_gen {
            return Err(SnapshotStoreError::StaleGeneration);
        }
        // Verify at least one active, consented, unpaused monitor still exists on this volume.
        let active_on_vol: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM monitor_scopes m
                 JOIN scopes s ON s.scope_id = m.scope_id
                 WHERE s.volume_token = ?1
                   AND m.enabled = 1 AND m.consent_granted = 1 AND m.paused = 0;",
                [volume_token],
                |r| r.get(0),
            )
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        if active_on_vol == 0 {
            return Err(SnapshotStoreError::StaleGeneration);
        }
        tx.execute(
            "INSERT INTO volume_samples (volume_token, recorded_ms, available_bytes, total_bytes, origin)
             VALUES (?1, ?2, ?3, ?4, 'automatic');",
            params![
                volume_token,
                recorded_ms,
                available_bytes.to_string(),
                total_bytes.to_string(),
            ],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        tx.execute(
            "UPDATE monitor_scopes
             SET last_volume_run_ms = ?1, updated_ms = ?1
             WHERE enabled = 1 AND paused = 0
               AND scope_id IN (SELECT scope_id FROM scopes WHERE volume_token = ?2);",
            params![recorded_ms, volume_token],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        prune_automatic_on_tx(&tx, now_ms)?;
        tx.commit().map_err(|_| SnapshotStoreError::WriteFailed)?;
        Ok(())
    }

    /// Runs automatic expiration on startup and after writes without touching manual snapshots.
    pub fn prune_automatic_history(&self, now_ms: i64) -> Result<(), SnapshotStoreError> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        if !self.db_path.exists() {
            return Ok(());
        }
        let mut conn = self.open_existing_checked()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        prune_automatic_on_tx(&tx, now_ms)?;
        tx.commit().map_err(|_| SnapshotStoreError::WriteFailed)?;
        Ok(())
    }

    /// Deletes automatic observations for one scope while keeping manual baselines (`A14`, `A16`).
    pub fn delete_automatic_history(&self, scope_id: &str) -> Result<(), SnapshotStoreError> {
        let next_auto = self.bump_memory_auto_generation();
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        if !self.db_path.exists() {
            return Ok(());
        }
        let mut conn = self.open_existing_checked()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        let vol_token: Option<String> = tx
            .query_row(
                "SELECT volume_token FROM scopes WHERE scope_id = ?1;",
                [scope_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        tx.execute(
            "DELETE FROM snapshots WHERE scope_id = ?1 AND origin = 'automatic';",
            [scope_id],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        if let Some(vt) = vol_token {
            let other_monitoring: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM monitor_scopes m
                     JOIN scopes s ON s.scope_id = m.scope_id
                     WHERE m.enabled = 1 AND m.consent_granted = 1
                       AND s.volume_token = ?1 AND m.scope_id != ?2;",
                    params![vt, scope_id],
                    |r| r.get(0),
                )
                .map_err(|_| SnapshotStoreError::WriteFailed)?;
            if other_monitoring == 0 {
                tx.execute("DELETE FROM volume_samples WHERE volume_token = ?1;", [vt])
                    .map_err(|_| SnapshotStoreError::WriteFailed)?;
            }
        }
        tx.execute(
            "UPDATE monitor_scopes SET last_folder_run_ms = NULL, last_volume_run_ms = NULL WHERE scope_id = ?1;",
            [scope_id],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        let db_auto = read_auto_generation_from_conn(&tx)?
            .saturating_add(1)
            .max(next_auto);
        tx.execute(
            "UPDATE store_meta SET value = ?1 WHERE key = ?2;",
            params![db_auto.to_string(), META_AUTO_GENERATION_KEY],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        tx.commit().map_err(|_| SnapshotStoreError::WriteFailed)?;
        self.auto_generation.store(db_auto, Ordering::Release);
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        Ok(())
    }

    /// Queries bounded folder snapshots and volume samples inside `[from_ms, until_ms]`.
    /// Clamps automatic snapshots and shared volume samples to this scope's authorized retention
    /// window relative to `now_ms`, while keeping manual baselines visible (`P04`).
    pub fn query_history(
        &self,
        scope_id: &str,
        from_ms: i64,
        until_ms: i64,
    ) -> Result<HistorySeriesPayload, SnapshotStoreError> {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_millis()).ok())
            .unwrap_or(until_ms);
        self.query_history_at(scope_id, from_ms, until_ms, now_ms)
    }

    /// Deterministic injected-clock variant of `query_history` enforcing per-scope retention windows.
    pub fn query_history_at(
        &self,
        scope_id: &str,
        from_ms: i64,
        until_ms: i64,
        now_ms: i64,
    ) -> Result<HistorySeriesPayload, SnapshotStoreError> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
        if !self.db_path.exists() {
            return Ok(HistorySeriesPayload {
                scope_id: scope_id.to_string(),
                from_ms,
                until_ms,
                folder_snapshots: Vec::new(),
                volume_samples: Vec::new(),
                monitor: None,
            });
        }
        let conn = self.open_existing_checked()?;
        let scope_meta: Option<(String, i64)> = conn
            .query_row(
                "SELECT s.volume_token, COALESCE(m.retention_days, 30)
                 FROM scopes s
                 LEFT JOIN monitor_scopes m ON m.scope_id = s.scope_id
                 WHERE s.scope_id = ?1;",
                [scope_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
        let Some((vt, raw_days)) = scope_meta else {
            return Ok(HistorySeriesPayload {
                scope_id: scope_id.to_string(),
                from_ms,
                until_ms,
                folder_snapshots: Vec::new(),
                volume_samples: Vec::new(),
                monitor: None,
            });
        };
        let retention_days = raw_days.clamp(1, 30);
        let retention_cutoff = now_ms.saturating_sub(retention_days.saturating_mul(DAY_MS));
        let auto_from_ms = from_ms.max(retention_cutoff);

        let sql = format!(
            "{SNAPSHOT_SELECT_SQL}
             WHERE sn.scope_id = ?1
               AND sn.finished_ms >= ?2 AND sn.finished_ms <= ?3
               AND (sn.origin = 'manual' OR sn.finished_ms >= ?4)
             ORDER BY sn.finished_ms ASC, sn.id ASC
             LIMIT ?5;"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
        let rows = stmt
            .query_map(
                params![
                    scope_id,
                    from_ms,
                    until_ms,
                    auto_from_ms,
                    MAX_HISTORY_SNAPSHOTS_QUERY
                ],
                map_snapshot_row,
            )
            .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
        let mut folder_snapshots = Vec::new();
        for item in rows {
            folder_snapshots.push(item.map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?);
        }

        let mut volume_samples = Vec::new();
        if auto_from_ms <= until_ms {
            let mut vstmt = conn
                .prepare(
                    "SELECT id, recorded_ms, available_bytes, total_bytes
                     FROM volume_samples
                     WHERE volume_token = ?1 AND recorded_ms >= ?2 AND recorded_ms <= ?3
                     ORDER BY recorded_ms ASC, id ASC
                     LIMIT ?4;",
                )
                .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
            let vrows = vstmt
                .query_map(
                    params![vt, auto_from_ms, until_ms, MAX_VOLUME_SAMPLES_PER_VOLUME],
                    |r| {
                        Ok(VolumeSampleRecord {
                            id: r.get(0)?,
                            recorded_ms: r.get(1)?,
                            available_bytes: r.get(2)?,
                            total_bytes: r.get(3)?,
                        })
                    },
                )
                .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
            for item in vrows {
                volume_samples.push(item.map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?);
            }
        }
        let monitor = read_monitor_state_on_conn(&conn, scope_id)?;
        Ok(HistorySeriesPayload {
            scope_id: scope_id.to_string(),
            from_ms,
            until_ms,
            folder_snapshots,
            volume_samples,
            monitor,
        })
    }

    /// Removes a single saved scope and cascades its snapshots, bumping generation (`H08`, `H15`).
    pub fn forget_scope(&self, scope_id: &str) -> Result<(), SnapshotStoreError> {
        let next_gen = self.bump_memory_generation();
        let next_auto = self.bump_memory_auto_generation();
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        if !self.db_path.exists() {
            return Ok(());
        }
        let mut conn = self.open_existing_checked()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        tx.execute("DELETE FROM scopes WHERE scope_id = ?1;", [scope_id])
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        // Delete orphaned volume_samples if no remaining authorized monitored scope uses that volume.
        tx.execute(
            "DELETE FROM volume_samples
             WHERE volume_token NOT IN (
                 SELECT s.volume_token FROM scopes s
                 JOIN monitor_scopes m ON m.scope_id = s.scope_id
                 WHERE m.enabled = 1 AND m.consent_granted = 1
             );",
            [],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        let db_gen = read_generation_from_conn(&tx)?
            .saturating_add(1)
            .max(next_gen);
        let db_auto = read_auto_generation_from_conn(&tx)?
            .saturating_add(1)
            .max(next_auto);
        tx.execute(
            "UPDATE store_meta SET value = ?1 WHERE key = ?2;",
            params![db_gen.to_string(), META_GENERATION_KEY],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        tx.execute(
            "UPDATE store_meta SET value = ?1 WHERE key = ?2;",
            params![db_auto.to_string(), META_AUTO_GENERATION_KEY],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        tx.commit().map_err(|_| SnapshotStoreError::WriteFailed)?;
        self.generation.store(db_gen, Ordering::Release);
        self.auto_generation.store(db_auto, Ordering::Release);
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        Ok(())
    }

    /// Deletes all saved scopes and snapshot history, bumping generation (`H08`, `H15`).
    pub fn delete_all_history(&self) -> Result<(), SnapshotStoreError> {
        let next_gen = self.bump_memory_generation();
        let next_auto = self.bump_memory_auto_generation();
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        if !self.db_path.exists() {
            return Ok(());
        }
        let mut conn = self.open_existing_checked()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        tx.execute("DELETE FROM volume_samples;", [])
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        tx.execute("DELETE FROM monitor_scopes;", [])
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        tx.execute("DELETE FROM snapshots;", [])
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        tx.execute("DELETE FROM scopes;", [])
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        let db_gen = read_generation_from_conn(&tx)?
            .saturating_add(1)
            .max(next_gen);
        let db_auto = read_auto_generation_from_conn(&tx)?
            .saturating_add(1)
            .max(next_auto);
        tx.execute(
            "UPDATE store_meta SET value = ?1 WHERE key = ?2;",
            params![db_gen.to_string(), META_GENERATION_KEY],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        tx.execute(
            "UPDATE store_meta SET value = ?1 WHERE key = ?2;",
            params![db_auto.to_string(), META_AUTO_GENERATION_KEY],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        tx.commit().map_err(|_| SnapshotStoreError::WriteFailed)?;
        self.generation.store(db_gen, Ordering::Release);
        self.auto_generation.store(db_auto, Ordering::Release);
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        Ok(())
    }
}

fn prune_automatic_on_tx(
    tx: &rusqlite::Transaction<'_>,
    now_ms: i64,
) -> Result<(), SnapshotStoreError> {
    // Prune automatic folder snapshots strictly by each scope's retention_days (never touching manual).
    let scope_rows: Vec<(String, i64)> = {
        let mut stmt = tx
            .prepare(
                "SELECT s.scope_id, COALESCE(m.retention_days, 30)
                 FROM scopes s
                 LEFT JOIN monitor_scopes m ON m.scope_id = s.scope_id;",
            )
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        let mapped = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        let mut list = Vec::new();
        for item in mapped {
            list.push(item.map_err(|_| SnapshotStoreError::WriteFailed)?);
        }
        list
    };
    for (scope_id, days) in scope_rows {
        let cutoff = now_ms.saturating_sub(days.max(1).saturating_mul(DAY_MS));
        tx.execute(
            "DELETE FROM snapshots WHERE scope_id = ?1 AND origin = 'automatic' AND finished_ms < ?2;",
            params![scope_id, cutoff],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        tx.execute(
            "DELETE FROM snapshots
             WHERE scope_id = ?1 AND origin = 'automatic'
               AND id NOT IN (
                   SELECT id FROM snapshots
                   WHERE scope_id = ?1 AND origin = 'automatic'
                   ORDER BY id DESC LIMIT ?2
               );",
            params![scope_id, MAX_AUTO_SNAPSHOTS_PER_SCOPE],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
    }

    // Shared-volume & disabled-scope retention policy:
    // 1. Orphan volume_samples (no scope references the volume_token) are removed immediately.
    // 2. If any scope on the volume has enabled = 1 AND consent_granted = 1 (active or paused),
    //    retain volume_samples up to MAX(retention_days) across those authorized scopes (capped 1..=30d).
    // 3. Otherwise (all scopes on the volume stopped/disabled), retain volume_samples at most up to
    //    MAX(COALESCE(m.retention_days, 30)) across the remaining scopes on that volume (capped 1..=30d),
    //    so stopping the final monitor NEVER leaves volume observations exempt from expiration.
    // 4. Every volume_token is also capped at MAX_VOLUME_SAMPLES_PER_VOLUME.
    tx.execute(
        "DELETE FROM volume_samples
         WHERE volume_token NOT IN (SELECT DISTINCT volume_token FROM scopes);",
        [],
    )
    .map_err(|_| SnapshotStoreError::WriteFailed)?;

    let vol_rows: Vec<(String, i64)> = {
        let mut stmt = tx
            .prepare(
                "SELECT v.volume_token,
                        COALESCE(
                            (SELECT MAX(m.retention_days)
                             FROM scopes s
                             JOIN monitor_scopes m ON m.scope_id = s.scope_id
                             WHERE s.volume_token = v.volume_token
                               AND m.enabled = 1 AND m.consent_granted = 1),
                            (SELECT MAX(m.retention_days)
                             FROM scopes s
                             JOIN monitor_scopes m ON m.scope_id = s.scope_id
                             WHERE s.volume_token = v.volume_token),
                            0
                        ) AS effective_days
                 FROM (SELECT DISTINCT volume_token FROM volume_samples) v;",
            )
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        let mapped = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .map_err(|_| SnapshotStoreError::WriteFailed)?;
        let mut list = Vec::new();
        for item in mapped {
            list.push(item.map_err(|_| SnapshotStoreError::WriteFailed)?);
        }
        list
    };
    for (vt, max_days) in vol_rows {
        if max_days <= 0 {
            tx.execute("DELETE FROM volume_samples WHERE volume_token = ?1;", [vt])
                .map_err(|_| SnapshotStoreError::WriteFailed)?;
            continue;
        }
        let bounded_days = max_days.clamp(1, 30);
        let cutoff = now_ms.saturating_sub(bounded_days.saturating_mul(DAY_MS));
        tx.execute(
            "DELETE FROM volume_samples WHERE volume_token = ?1 AND recorded_ms < ?2;",
            params![vt, cutoff],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
        tx.execute(
            "DELETE FROM volume_samples
             WHERE volume_token = ?1
               AND id NOT IN (
                   SELECT id FROM volume_samples
                   WHERE volume_token = ?1
                   ORDER BY recorded_ms DESC, id DESC LIMIT ?2
               );",
            params![vt, MAX_VOLUME_SAMPLES_PER_VOLUME],
        )
        .map_err(|_| SnapshotStoreError::WriteFailed)?;
    }
    Ok(())
}

fn list_snapshots_on_conn(
    conn: &Connection,
    scope_id: &str,
    limit: i64,
) -> Result<Vec<SnapshotRecord>, SnapshotStoreError> {
    let sql = format!("{SNAPSHOT_SELECT_SQL} WHERE sn.scope_id = ?1 ORDER BY sn.id DESC LIMIT ?2;");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
    let rows = stmt
        .query_map(params![scope_id, limit], map_snapshot_row)
        .map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?;
    let mut out = Vec::new();
    for item in rows {
        out.push(item.map_err(|_| SnapshotStoreError::CorruptOrUnreadable)?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use whatgrew::{FileIdentity, VolumeId, VolumeSpaceReading};

    use super::*;

    fn temp_db(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir()
            .join(format!(
                "whatgrew_m24_db_{}_{}_{tag}",
                std::process::id(),
                nanos
            ))
            .join("snapshots.sqlite")
    }

    fn cleanup_db(path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = fs::remove_dir_all(parent);
        }
    }

    fn test_root(path: &str, vol: &str, ser: u64, fid: u128) -> ActivityRootInfo {
        ActivityRootInfo {
            label: "demo".to_string(),
            scope_description: "Local fixed folder",
            path: PathBuf::from(path),
            volume_id: VolumeId::new(vol).unwrap(),
            root_identity: FileIdentity::new(ser, fid),
        }
    }

    fn test_measurement(bytes: Option<u64>, ts: i64) -> SnapshotMeasurement {
        SnapshotMeasurement {
            started_ms: ts - 50,
            finished_ms: ts,
            schema_version: 1,
            policy_version: 1,
            allocation_metric: "allocated_unique_v1",
            complete: bytes.is_some(),
            allocated_bytes: bytes,
            file_count: 2,
            entries_examined: 4,
            unreadable_dirs: 0,
            unreadable_files: 0,
            cloud_only_files: 0,
            skips_redirect: 0,
            skips_mount: 0,
            skips_other: 0,
            depth_limit_hit: false,
            budget_hit: false,
            failure_reason: if bytes.is_some() {
                None
            } else {
                Some(whatgrew::SnapshotFailureReason::UnreadableEntries)
            },
            volume_space: Some(VolumeSpaceReading {
                available_bytes: 50_000_000_000,
                total_bytes: 100_000_000_000,
            }),
            root_verified_after: true,
        }
    }

    #[test]
    fn h01_no_database_created_without_consent() {
        let db = temp_db("h01");
        let store = SnapshotStore::new(db.clone());
        assert!(!db.exists());
        assert!(store.list_scopes().unwrap().is_empty());
        assert!(!db.exists());
        assert_eq!(
            store.save_snapshot(
                SaveTarget::NewScope {
                    label: "downloads",
                    consented: false
                },
                &test_root(r"C:\Users\secret_name\Downloads", "vol-guid-secret", 1, 2),
                &test_measurement(Some(100), 1000),
                0
            ),
            Err(SnapshotStoreError::ConsentRequired)
        );
        assert!(!db.exists());
        cleanup_db(&db);
    }

    #[test]
    fn h05_h08_h12_h13_persistence_privacy_mismatch_and_forget() {
        let db = temp_db("privacy");
        let secret_path = r"C:\Users\alice_secret_user\PrivateDocs";
        let secret_vol = r"\\?\Volume{12345678-dead-beef-cafe-000000000001}\";
        let root = test_root(secret_path, secret_vol, 987654321, 0xCAFE_BABE_1234_5678);

        let store = SnapshotStore::new(db.clone());
        let g = store.current_generation();
        let (scope_id, first) = store
            .save_snapshot(
                SaveTarget::NewScope {
                    label: "PrivateDocs",
                    consented: true,
                },
                &root,
                &test_measurement(Some(9_007_199_254_740_993), 1_000),
                g,
            )
            .unwrap();
        assert_eq!(first.allocated_bytes.as_deref(), Some("9007199254740993"));

        // Inspect raw SQLite file bytes: zero raw path, username, volume GUID, or file ID strings!
        let _ = store.list_scopes().unwrap();
        let raw_db = fs::read(&db).unwrap();
        let raw_lossy = String::from_utf8_lossy(&raw_db);
        assert!(!raw_lossy.contains("alice_secret_user"));
        assert!(!raw_lossy.contains("12345678-dead-beef"));

        // Reopen fresh store (simulates app restart -> H13).
        let reopened = SnapshotStore::new(db.clone());
        let scopes = reopened.list_scopes().unwrap();
        assert_eq!(scopes.len(), 1);
        assert_eq!(scopes[0].scope_id, scope_id);
        assert!(scopes[0].needs_folder_selection);

        // Reselect matching root succeeds; wrong root or wrong volume fails closed (H12).
        assert_eq!(
            reopened
                .verify_root_matches_scope(&scope_id, &root)
                .unwrap(),
            VerifyScopeMatch::Matched
        );
        let replaced = test_root(secret_path, secret_vol, 987654321, 0x9999);
        assert!(matches!(
            reopened
                .verify_root_matches_scope(&scope_id, &replaced)
                .unwrap(),
            VerifyScopeMatch::Mismatch { .. }
        ));
        let diff_vol = test_root(secret_path, "other-vol", 987654321, 0xCAFE_BABE_1234_5678);
        assert!(matches!(
            reopened
                .verify_root_matches_scope(&scope_id, &diff_vol)
                .unwrap(),
            VerifyScopeMatch::Mismatch { .. }
        ));

        // Second snapshot persists exact +2 delta beyond 2^53.
        let g2 = reopened.current_generation();
        reopened
            .save_snapshot(
                SaveTarget::ExistingScope {
                    scope_id: &scope_id,
                },
                &root,
                &test_measurement(Some(9_007_199_254_740_995), 2_000),
                g2,
            )
            .unwrap();
        let cmp = reopened
            .compare_scope(&scope_id, None, None)
            .unwrap()
            .unwrap();
        assert!(cmp.comparable);
        assert_eq!(cmp.folder_delta_bytes.as_deref(), Some("2"));

        // Forget scope removes scope & snapshots; persists across restart (H08).
        reopened.forget_scope(&scope_id).unwrap();
        assert!(SnapshotStore::new(db.clone())
            .list_scopes()
            .unwrap()
            .is_empty());

        cleanup_db(&db);
    }

    #[test]
    fn h07_h15_generation_guard_and_corrupt_schema_fail_closed() {
        let db = temp_db("h15");
        let root = test_root(r"C:\demo", "vol-1", 1, 1);
        let store = SnapshotStore::new(db.clone());
        let g0 = store.current_generation();
        let (scope_id, _) = store
            .save_snapshot(
                SaveTarget::NewScope {
                    label: "demo",
                    consented: true,
                },
                &root,
                &test_measurement(Some(4_000), 1_000),
                g0,
            )
            .unwrap();

        // Simulate in-flight snapshot started at g_before, then history cleared before commit.
        let g_before = store.current_generation();
        store.delete_all_history().unwrap();
        let err = store
            .save_snapshot(
                SaveTarget::ExistingScope {
                    scope_id: &scope_id,
                },
                &root,
                &test_measurement(Some(9_000), 2_000),
                g_before,
            )
            .unwrap_err();
        assert_eq!(err, SnapshotStoreError::StaleGeneration);
        assert!(store.list_scopes().unwrap().is_empty());

        // Unknown newer schema version fails closed without wiping file.
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch("PRAGMA user_version = 99;").unwrap();
        }
        let err_schema = SnapshotStore::new(db.clone()).list_scopes().unwrap_err();
        assert_eq!(err_schema, SnapshotStoreError::UnsupportedSchema);
        assert!(db.exists());
        cleanup_db(&db);
    }

    #[test]
    fn retention_caps_snapshots_per_scope_at_100() {
        let db = temp_db("retention");
        let root = test_root(r"C:\demo", "vol-1", 1, 7);
        let store = SnapshotStore::new(db.clone());
        let g = store.current_generation();
        let (scope_id, _) = store
            .save_snapshot(
                SaveTarget::NewScope {
                    label: "demo",
                    consented: true,
                },
                &root,
                &test_measurement(Some(1_000), 1),
                g,
            )
            .unwrap();
        for i in 2..=105 {
            store
                .save_snapshot(
                    SaveTarget::ExistingScope {
                        scope_id: &scope_id,
                    },
                    &root,
                    &test_measurement(Some(1_000 + i), i as i64),
                    g,
                )
                .unwrap();
        }
        let all = store.list_snapshots(&scope_id).unwrap();
        assert_eq!(all.len(), MAX_MANUAL_SNAPSHOTS_PER_SCOPE as usize);
        assert_eq!(all[0].allocated_bytes.as_deref(), Some("1105"));
        cleanup_db(&db);
    }

    #[test]
    fn a22_h07_real_transaction_abort_preserves_baseline_and_recovers() {
        let db = temp_db("a22");
        let root_a = test_root(r"C:\demo-a", "vol-1", 1, 1);
        let root_b = test_root(r"C:\demo-b", "vol-1", 1, 2);
        let store = SnapshotStore::new(db.clone());
        let g = store.current_generation();
        let (scope_a, baseline) = store
            .save_snapshot(
                SaveTarget::NewScope {
                    label: "demo-a",
                    consented: true,
                },
                &root_a,
                &test_measurement(Some(80_000), 1_000),
                g,
            )
            .unwrap();
        assert_eq!(baseline.allocated_bytes.as_deref(), Some("80000"));

        // Inject a deterministic SQLite trigger aborting snapshot inserts.
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TRIGGER fail_insert BEFORE INSERT ON snapshots
                 BEGIN SELECT RAISE(ABORT, 'injected_disk_full'); END;",
            )
            .unwrap();
        }

        // Second snapshot for existing scope fails cleanly.
        assert_eq!(
            store.save_snapshot(
                SaveTarget::ExistingScope { scope_id: &scope_a },
                &root_a,
                &test_measurement(Some(99_000), 2_000),
                g,
            ),
            Err(SnapshotStoreError::WriteFailed)
        );
        // New scope whose snapshot insert fails must NOT leave an orphan scope row!
        assert_eq!(
            store.save_snapshot(
                SaveTarget::NewScope {
                    label: "orphan-check",
                    consented: true,
                },
                &root_b,
                &test_measurement(Some(50_000), 2_500),
                g,
            ),
            Err(SnapshotStoreError::WriteFailed)
        );

        // Close and reopen fresh store: baseline intact, zero partial snapshot, zero orphan scope.
        let reopened = SnapshotStore::new(db.clone());
        let scopes = reopened.list_scopes().unwrap();
        assert_eq!(scopes.len(), 1);
        assert_eq!(scopes[0].scope_id, scope_a);
        let snaps = reopened.list_snapshots(&scope_a).unwrap();
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].allocated_bytes.as_deref(), Some("80000"));

        // Remove injected failure and verify recovery works.
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch("DROP TRIGGER fail_insert;").unwrap();
        }
        let g2 = reopened.current_generation();
        let (_, recovered) = reopened
            .save_snapshot(
                SaveTarget::ExistingScope { scope_id: &scope_a },
                &root_a,
                &test_measurement(Some(82_000), 3_000),
                g2,
            )
            .unwrap();
        assert_eq!(recovered.allocated_bytes.as_deref(), Some("82000"));
        assert_eq!(reopened.list_snapshots(&scope_a).unwrap().len(), 2);
        cleanup_db(&db);
    }

    #[test]
    fn h07_retention_pruning_rollback_preserves_existing_snapshots() {
        let db = temp_db("prune_rb");
        let root = test_root(r"C:\demo", "vol-1", 1, 9);
        let store = SnapshotStore::new(db.clone());
        let g = store.current_generation();
        let (scope_id, _) = store
            .save_snapshot(
                SaveTarget::NewScope {
                    label: "demo",
                    consented: true,
                },
                &root,
                &test_measurement(Some(1_000), 1),
                g,
            )
            .unwrap();
        for i in 2..=100 {
            store
                .save_snapshot(
                    SaveTarget::ExistingScope {
                        scope_id: &scope_id,
                    },
                    &root,
                    &test_measurement(Some(1_000 + i), i as i64),
                    g,
                )
                .unwrap();
        }
        assert_eq!(store.list_snapshots(&scope_id).unwrap().len(), 100);

        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TRIGGER fail_prune BEFORE DELETE ON snapshots
                 BEGIN SELECT RAISE(ABORT, 'injected_prune_failure'); END;",
            )
            .unwrap();
        }
        // 101st insert triggers retention DELETE which aborts -> entire tx rolls back!
        assert_eq!(
            store.save_snapshot(
                SaveTarget::ExistingScope {
                    scope_id: &scope_id,
                },
                &root,
                &test_measurement(Some(99_999), 101),
                g,
            ),
            Err(SnapshotStoreError::WriteFailed)
        );
        let after_abort = store.list_snapshots(&scope_id).unwrap();
        assert_eq!(after_abort.len(), 100);
        assert_eq!(after_abort[0].allocated_bytes.as_deref(), Some("1100"));

        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch("DROP TRIGGER fail_prune;").unwrap();
        }
        store
            .save_snapshot(
                SaveTarget::ExistingScope {
                    scope_id: &scope_id,
                },
                &root,
                &test_measurement(Some(1_101), 101),
                g,
            )
            .unwrap();
        let recovered = store.list_snapshots(&scope_id).unwrap();
        assert_eq!(recovered.len(), 100);
        assert_eq!(recovered[0].allocated_bytes.as_deref(), Some("1101"));
        cleanup_db(&db);
    }

    #[test]
    fn a02_a18_v1_to_v2_migration_preserves_manual_data_and_rolls_back_on_fault() {
        let db = temp_db("migrate");
        fs::create_dir_all(db.parent().unwrap()).unwrap();
        let salt_hex = "ab".repeat(32);
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(&format!(
                "CREATE TABLE store_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO store_meta VALUES ('db_salt_hex', '{salt_hex}');
                 INSERT INTO store_meta VALUES ('generation', '0');
                 CREATE TABLE scopes (
                     scope_id TEXT PRIMARY KEY, label TEXT NOT NULL,
                     root_token TEXT NOT NULL, volume_token TEXT NOT NULL,
                     scope_description TEXT NOT NULL, created_ms INTEGER NOT NULL,
                     updated_ms INTEGER NOT NULL, UNIQUE(root_token, volume_token)
                 );
                 INSERT INTO scopes VALUES ('s-legacy', 'OldManual', 'rr', 'vv', 'Local fixed folder', 100, 100);
                 CREATE TABLE snapshots (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     scope_id TEXT NOT NULL REFERENCES scopes(scope_id) ON DELETE CASCADE,
                     root_token TEXT NOT NULL, volume_token TEXT NOT NULL,
                     schema_version INTEGER NOT NULL, policy_version INTEGER NOT NULL,
                     allocation_metric TEXT NOT NULL, started_ms INTEGER NOT NULL,
                     finished_ms INTEGER NOT NULL, complete INTEGER NOT NULL CHECK (complete IN (0, 1)),
                     allocated_bytes TEXT, file_count INTEGER NOT NULL, entries_examined INTEGER NOT NULL,
                     unreadable_dirs INTEGER NOT NULL, unreadable_files INTEGER NOT NULL,
                     cloud_only_files INTEGER NOT NULL, skips_redirect INTEGER NOT NULL,
                     skips_mount INTEGER NOT NULL, skips_other INTEGER NOT NULL,
                     failure_reason TEXT, volume_available_bytes TEXT, volume_total_bytes TEXT
                 );
                 INSERT INTO snapshots VALUES (1, 's-legacy', 'rr', 'vv', 1, 1, 'allocated_unique_v1', 90, 100, 1, '42000', 3, 4, 0, 0, 0, 0, 0, 0, NULL, NULL, NULL);
                 PRAGMA user_version = 1;"
            ))
            .unwrap();
        }

        // A18: inject migration failure on store_meta insert -> rollback leaves user_version = 1!
        {
            let mut conn = Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TRIGGER fail_meta BEFORE INSERT ON store_meta
                 BEGIN SELECT RAISE(ABORT, 'injected_migration_failure'); END;",
            )
            .unwrap();
            assert_eq!(
                migrate_v1_to_v2_on_conn(&mut conn),
                Err(SnapshotStoreError::WriteFailed)
            );
            let ver: i64 = conn
                .query_row("PRAGMA user_version;", [], |r| r.get(0))
                .unwrap();
            assert_eq!(ver, 1);
            conn.execute_batch("DROP TRIGGER fail_meta;").unwrap();
        }

        // Now migrate cleanly via SnapshotStore::list_scopes (A02).
        let store = SnapshotStore::new(db.clone());
        let scopes = store.list_scopes().unwrap();
        assert_eq!(scopes.len(), 1);
        assert_eq!(scopes[0].label, "OldManual");
        assert_eq!(scopes[0].manual_snapshot_count, 1);
        assert_eq!(scopes[0].auto_snapshot_count, 0);
        assert!(scopes[0].monitor.is_none());
        assert!(store.list_active_monitors().unwrap().is_empty());
        let snaps = store.list_snapshots("s-legacy").unwrap();
        assert_eq!(snaps[0].allocated_bytes.as_deref(), Some("42000"));
        assert_eq!(snaps[0].origin, "manual");
        cleanup_db(&db);
    }

    #[test]
    fn a12_a13_a14_separate_retention_preserves_manual_baselines() {
        let db = temp_db("ret_auto");
        let root = test_root(r"C:\demo", "vol-1", 1, 5);
        let store = SnapshotStore::new(db.clone());
        let g = store.current_generation();
        let (scope_id, _) = store
            .save_snapshot(
                SaveTarget::NewScope {
                    label: "demo",
                    consented: true,
                },
                &root,
                &test_measurement(Some(80_000_000_000), 1_000),
                g,
            )
            .unwrap();
        let (auto_gen, consent_gen, _) =
            store.enable_monitoring(&scope_id, 30, true, 1_000).unwrap();

        // A13: 120 automatic 6-hour snapshots spanning 30 days are ALL retained (never evicted at 100!).
        let base = 1_700_000_000_000_i64;
        let step = 21_600_000_i64; // 6 hours
        for i in 0..120_i64 {
            let ts = base + i * step;
            store
                .save_auto_snapshot(
                    &scope_id,
                    &root,
                    &test_measurement(Some(80_000_000_000 + i as u64 * 1000), ts),
                    auto_gen,
                    consent_gen,
                    ts,
                )
                .unwrap();
        }
        let now_30 = base + 119 * step;
        let all = store.list_snapshots(&scope_id).unwrap();
        let manual_count = all.iter().filter(|s| s.origin == "manual").count();
        let auto_count = all.iter().filter(|s| s.origin == "automatic").count();
        // A14: manual baseline preserved intact!
        assert_eq!(manual_count, 1);
        assert_eq!(auto_count, 120);

        // A12: switching retention to 7 days expires older automatic rows while preserving manual!
        store
            .set_monitoring_retention(&scope_id, 7, now_30)
            .unwrap();
        let after_7 = store.list_snapshots(&scope_id).unwrap();
        assert_eq!(after_7.iter().filter(|s| s.origin == "manual").count(), 1);
        let auto_after_7 = after_7.iter().filter(|s| s.origin == "automatic").count();
        assert!((28..=29).contains(&auto_after_7), "got {auto_after_7}");
        cleanup_db(&db);
    }

    #[test]
    fn p03_p04_p08_volume_retention_disabled_shared_paused_and_restart() {
        let db = temp_db("vol_ret_m26");
        let root_a = test_root(r"C:\shared\a", "vol-shared", 1, 10);
        let root_b = test_root(r"C:\shared\b", "vol-shared", 1, 20);
        let store = SnapshotStore::new(db.clone());
        let g = store.current_generation();
        let base = 1_700_000_000_000_i64;

        let (scope_a, _) = store
            .save_snapshot(
                SaveTarget::NewScope {
                    label: "A",
                    consented: true,
                },
                &root_a,
                &test_measurement(Some(10_000), base),
                g,
            )
            .unwrap();
        let (scope_b, _) = store
            .save_snapshot(
                SaveTarget::NewScope {
                    label: "B",
                    consented: true,
                },
                &root_b,
                &test_measurement(Some(20_000), base),
                g,
            )
            .unwrap();

        let (auto_gen, cg_a, vol_tok) = store.enable_monitoring(&scope_a, 7, true, base).unwrap();
        let (_, _, vol_tok_b) = store.enable_monitoring(&scope_b, 30, true, base).unwrap();
        assert_eq!(vol_tok, vol_tok_b);

        // Save volume samples spanning day 0, day 15, and day 29 (now = day 29).
        let day0 = base;
        let day15 = base + 15 * DAY_MS;
        let day29 = base + 29 * DAY_MS;
        for ts in [day0, day15, day29] {
            store
                .save_volume_sample(&vol_tok, 50_000, 100_000, ts, auto_gen, ts)
                .unwrap();
        }
        // Save automatic folder snapshot on A at day 0 (pruned later once day 29 arrives) and day 28.
        store
            .save_auto_snapshot(
                &scope_a,
                &root_a,
                &test_measurement(Some(11_000), day0),
                auto_gen,
                cg_a,
                day0,
            )
            .unwrap();
        store
            .save_auto_snapshot(
                &scope_a,
                &root_a,
                &test_measurement(Some(12_000), day29 - DAY_MS),
                auto_gen,
                cg_a,
                day29,
            )
            .unwrap();

        // P04: Scope A (7d) MUST only expose day29 volume sample, while Scope B (30d) sees all 3!
        let hist_a = store
            .query_history_at(&scope_a, day0, day29, day29)
            .unwrap();
        assert_eq!(hist_a.volume_samples.len(), 1);
        assert_eq!(hist_a.volume_samples[0].recorded_ms, day29);
        // Manual baseline for A stays visible despite 7d automatic retention!
        assert_eq!(
            hist_a
                .folder_snapshots
                .iter()
                .filter(|s| s.origin == "manual")
                .count(),
            1
        );
        assert_eq!(
            hist_a
                .folder_snapshots
                .iter()
                .filter(|s| s.origin == "automatic")
                .count(),
            1
        );

        let hist_b = store
            .query_history_at(&scope_b, day0, day29, day29)
            .unwrap();
        assert_eq!(hist_b.volume_samples.len(), 3);

        // Explicit auto delete on A preserves B's shared volume samples because B is still enabled.
        store.delete_automatic_history(&scope_a).unwrap();
        assert_eq!(
            store
                .query_history_at(&scope_b, day0, day29, day29)
                .unwrap()
                .volume_samples
                .len(),
            3
        );
        assert_eq!(
            store
                .list_snapshots(&scope_a)
                .unwrap()
                .iter()
                .filter(|s| s.origin == "manual")
                .count(),
            1
        );

        // Paused B retains its window until reduced; reducing retention while paused prunes immediately.
        store.set_monitoring_paused(&scope_b, true, day29).unwrap();
        store.set_monitoring_retention(&scope_b, 7, day29).unwrap();
        assert_eq!(
            store
                .query_history_at(&scope_b, day0, day29, day29)
                .unwrap()
                .volume_samples
                .len(),
            1
        );

        // P03: Stop the FINAL monitor on the volume (now both A & B have retention_days=7, enabled=0).
        store.stop_monitoring(&scope_a, day29).unwrap();
        store.stop_monitoring(&scope_b, day29).unwrap();
        assert!(store.list_active_monitors().unwrap().is_empty());

        // Before pruning runs, opening history past expiry (day 37) hides expired observations.
        let day37 = day29 + 8 * DAY_MS;
        assert!(store
            .query_history_at(&scope_b, day0, day37, day37)
            .unwrap()
            .volume_samples
            .is_empty());

        // P08: Prune on restart with zero active monitors deletes expired volume samples from SQLite
        // while keeping manual baselines intact!
        let restarted = SnapshotStore::new(db.clone());
        restarted.prune_automatic_history(day37).unwrap();
        let conn = Connection::open(&db).unwrap();
        let vol_left: i64 = conn
            .query_row("SELECT COUNT(*) FROM volume_samples;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(vol_left, 0);
        assert_eq!(
            restarted
                .list_snapshots(&scope_a)
                .unwrap()
                .iter()
                .filter(|s| s.origin == "manual")
                .count(),
            1
        );
        assert_eq!(
            restarted
                .list_snapshots(&scope_b)
                .unwrap()
                .iter()
                .filter(|s| s.origin == "manual")
                .count(),
            1
        );

        // Reducing retention while disabled also prunes immediately.
        let (ag2, _, _) = restarted
            .enable_monitoring(&scope_b, 30, true, day37)
            .unwrap();
        restarted
            .save_volume_sample(&vol_tok, 40_000, 100_000, day37 - 10 * DAY_MS, ag2, day37)
            .unwrap();
        restarted.stop_monitoring(&scope_b, day37).unwrap();
        restarted
            .set_monitoring_retention(&scope_b, 7, day37)
            .unwrap();
        let vol_after_disabled_reduce: i64 = conn
            .query_row("SELECT COUNT(*) FROM volume_samples;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(vol_after_disabled_reduce, 0);

        // Forgetting both scopes removes any remaining volume_samples cleanly.
        restarted.forget_scope(&scope_a).unwrap();
        restarted.forget_scope(&scope_b).unwrap();
        let orphan_vols: i64 = conn
            .query_row("SELECT COUNT(*) FROM volume_samples;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(orphan_vols, 0);
        drop(conn);
        cleanup_db(&db);
    }
}
