//! Pure, privacy-safe recent storage investigation model, aggregator, and category rules.
//!
//! Uses integer UTC milliseconds `[from_ms, until_ms)` and checked `u64` allocated bytes.
//! Never reads file contents, never follows redirects, never substitutes logical length for
//! allocation, and never treats Unix `ctime` as creation/birth time.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use crate::error::CoreError;
use crate::folder::FileIdentity;
use crate::model::{
    VolumeId, MAX_DEDUP_IDENTITIES, MAX_ELAPSED_MS, MAX_SCAN_DEPTH, MAX_SCAN_DURATION_MS,
    MAX_SCAN_ENTRIES, SCAN_CANCEL_CHECK_INTERVAL,
};
use crate::record::Cancellation;

/// Default maximum displayed rows retained independently for each filter (All / Created / Modified).
pub const DEFAULT_ACTIVITY_LIMIT: usize = 50;

/// Hard upper bound for displayed rows per filter.
pub const MAX_ACTIVITY_LIMIT: usize = 200;

/// Preset elapsed durations (independent of daylight saving transitions).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeWindowPreset {
    LastHour,
    Last24Hours,
    Last7Days,
}

impl TimeWindowPreset {
    pub const fn duration_ms(self) -> i64 {
        match self {
            Self::LastHour => 3_600_000,
            Self::Last24Hours => 86_400_000,
            Self::Last7Days => 604_800_000,
        }
    }
}

/// Frozen half-open UTC millisecond interval `[from_ms, until_ms)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActivityWindow {
    pub from_ms: i64,
    pub until_ms: i64,
}

impl ActivityWindow {
    pub fn from_preset(preset: TimeWindowPreset, now_ms: i64) -> Result<Self, CoreError> {
        let dur = preset.duration_ms();
        let from_ms = now_ms
            .checked_sub(dur)
            .filter(|&v| v >= 0)
            .ok_or(CoreError::InvalidTimeWindow)?;
        if now_ms > MAX_ELAPSED_MS as i64 || from_ms >= now_ms {
            return Err(CoreError::InvalidTimeWindow);
        }
        Ok(Self {
            from_ms,
            until_ms: now_ms,
        })
    }

    pub fn custom(from_ms: i64, until_ms: i64, now_ms: i64) -> Result<Self, CoreError> {
        if from_ms < 0 || until_ms < 0 || until_ms > MAX_ELAPSED_MS as i64 {
            return Err(CoreError::InvalidTimeWindow);
        }
        if from_ms >= until_ms {
            return Err(CoreError::InvalidTimeWindow);
        }
        if until_ms > now_ms {
            return Err(CoreError::FutureTimeWindow);
        }
        Ok(Self { from_ms, until_ms })
    }
}

/// Evidence classification bucket for a file inside `[from_ms, until_ms)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityBucket {
    Created,
    Modified,
}

impl ActivityBucket {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Modified => "modified",
        }
    }
}

/// Filter selector for ranked investigation rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityFilter {
    All,
    Created,
    Modified,
}

/// Terminal status of an investigation run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityStatus {
    Complete,
    Partial,
    Cancelled,
    Unavailable,
}

impl ActivityStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Partial => "partial",
            Self::Cancelled => "cancelled",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Normalized entry kind passed into the pure investigation aggregator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityEntryKind {
    Regular,
    Symlink,
    Junction,
    Redirect,
    Placeholder,
    Mount,
    Special,
    Unreadable,
}

/// Explicit stop condition injected after supplied observations (budget exhaustion or cancel).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityStopReason {
    Budget,
    Cancel,
}

/// Counts of skipped entries and read failures by category.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActivitySkips {
    pub symlinks: u64,
    pub junctions: u64,
    pub redirects: u64,
    pub placeholders: u64,
    pub mounts: u64,
    pub special: u64,
    pub unreadable: u64,
    pub depth_limit: u64,
}

impl ActivitySkips {
    pub const fn total(self) -> u64 {
        self.symlinks
            .saturating_add(self.junctions)
            .saturating_add(self.redirects)
            .saturating_add(self.placeholders)
            .saturating_add(self.mounts)
            .saturating_add(self.special)
            .saturating_add(self.unreadable)
            .saturating_add(self.depth_limit)
    }
}

/// Offline likely storage category with careful, non-attributive guidance text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActivityCategory {
    pub id: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
}

pub const CATEGORY_XCODE_DERIVED_DATA: ActivityCategory = ActivityCategory {
    id: "xcode-derived-data",
    label: "Xcode DerivedData",
    hint: "Often contains Xcode build outputs and index files.",
};

pub const CATEGORY_OLLAMA_MODELS: ActivityCategory = ActivityCategory {
    id: "ollama-models",
    label: "Ollama models",
    hint: "Often contains downloaded local model weights.",
};

pub const CATEGORY_HUGGINGFACE_CACHE: ActivityCategory = ActivityCategory {
    id: "huggingface-cache",
    label: "Hugging Face cache",
    hint: "Often contains downloaded models and datasets.",
};

pub const CATEGORY_NODE_MODULES: ActivityCategory = ActivityCategory {
    id: "node-modules",
    label: "Development dependencies",
    hint: "Often contains installed JavaScript packages.",
};

pub const CATEGORY_ARCHIVES: ActivityCategory = ActivityCategory {
    id: "archives",
    label: "Archives",
    hint: "Compressed archive or disk image file.",
};

pub const CATEGORY_VIDEO: ActivityCategory = ActivityCategory {
    id: "video",
    label: "Video",
    hint: "Video or screen-recording media file.",
};

pub const CATEGORY_OTHER: ActivityCategory = ActivityCategory {
    id: "other",
    label: "Other files",
    hint: "Unclassified local file.",
};

/// Known OS-specific user root anchors used to avoid false-positive app recognition.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KnownAppAnchors {
    pub home_dirs: Vec<PathBuf>,
    pub xdg_cache_homes: Vec<PathBuf>,
    pub ollama_model_dirs: Vec<PathBuf>,
    pub cargo_homes: Vec<PathBuf>,
    pub local_app_data_dirs: Vec<PathBuf>,
}

impl KnownAppAnchors {
    /// Reads anchor directories from the current process environment (absolute paths only).
    pub fn from_env() -> Self {
        let mut anchors = Self::default();
        for key in ["HOME", "USERPROFILE"] {
            if let Some(val) = std::env::var_os(key) {
                let p = PathBuf::from(val);
                if p.is_absolute() {
                    anchors.home_dirs.push(p);
                }
            }
        }
        if let Some(val) = std::env::var_os("XDG_CACHE_HOME") {
            let p = PathBuf::from(val);
            if p.is_absolute() {
                anchors.xdg_cache_homes.push(p);
            }
        }
        if let Some(val) = std::env::var_os("OLLAMA_MODELS") {
            let p = PathBuf::from(val);
            if p.is_absolute() {
                anchors.ollama_model_dirs.push(p);
            }
        }
        if let Some(val) = std::env::var_os("CARGO_HOME") {
            let p = PathBuf::from(val);
            if p.is_absolute() {
                anchors.cargo_homes.push(p);
            }
        }
        if let Some(val) = std::env::var_os("LOCALAPPDATA") {
            let p = PathBuf::from(val);
            if p.is_absolute() {
                anchors.local_app_data_dirs.push(p);
            }
        }
        anchors
    }
}

/// Classifies a file into an offline storage category using the declarative rule table in
/// `core/src/recognition.rs` (anchored app roots, exact component matching, and extension fallback).
///
/// Never follows symlinks and never inspects file contents.
pub fn classify_storage_category(
    full_path: &Path,
    anchors: &KnownAppAnchors,
    case_insensitive: bool,
) -> ActivityCategory {
    let platform = if case_insensitive && !cfg!(any(target_os = "macos", target_os = "linux")) {
        crate::recognition::RecognitionPlatform::Windows
    } else if cfg!(target_os = "macos") {
        crate::recognition::RecognitionPlatform::Macos
    } else if cfg!(target_os = "linux") {
        crate::recognition::RecognitionPlatform::Linux
    } else {
        crate::recognition::RecognitionPlatform::current()
    };
    crate::recognition::classify_with_rules(full_path, anchors, case_insensitive, platform)
}

/// Sanitizes an untrusted filename or relative parent label for safe text rendering.
///
/// Replaces ASCII/C1 control characters and Unicode bidirectional overrides/isolates with U+FFFD.
pub fn sanitize_display_label(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            let is_bidi = matches!(
                c,
                '\u{061C}'
                    | '\u{200E}'
                    | '\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2066}'..='\u{2069}'
            );
            if c.is_control() || is_bidi {
                '\u{FFFD}'
            } else {
                c
            }
        })
        .collect()
}

/// Normalizes a relative path into `/` separators without leading `./` or trailing `/`.
pub fn normalize_relative_path(path: &Path) -> String {
    let mut parts = Vec::new();
    for comp in path.components() {
        if let Component::Normal(seg) = comp {
            parts.push(seg.to_string_lossy().into_owned());
        }
    }
    parts.join("/")
}

/// One normalized observation fed into the pure investigation aggregator.
#[derive(Clone)]
pub struct ActivityObservation {
    /// Display/adapter row identifier (never a full absolute path).
    pub id: String,
    /// Short display filename (sanitized when exposed in rows).
    pub display_name: String,
    /// Short normalized relative parent directory (empty string for direct children).
    pub rel_parent: String,
    /// Sort-normalized label used for deterministic tie-breaking.
    pub sort_label: String,
    /// Secondary deterministic tie-breaker key.
    pub stable_key: String,
    pub kind: ActivityEntryKind,
    pub allocated_bytes: u64,
    pub logical_bytes: Option<u64>,
    /// True filesystem birth/creation timestamp in UTC ms. Never Unix `ctime`.
    pub birth_ms: Option<i64>,
    /// Last write / modification timestamp in UTC ms.
    pub modified_ms: Option<i64>,
    /// Hard-link count (`>= 1` for valid regular files; `0` invalidates totals).
    pub links: u64,
    /// In-memory file identity required whenever `links > 1`.
    pub identity: Option<FileIdentity>,
    /// Classified offline storage category.
    pub category: ActivityCategory,
    /// Optional backend-only reveal metadata retained strictly in memory.
    pub reveal: Option<RevealCandidate>,
}

impl fmt::Debug for ActivityObservation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActivityObservation")
            .field("kind", &self.kind)
            .field("allocated_bytes", &self.allocated_bytes)
            .field("links", &self.links)
            .field("identity", &self.identity)
            .finish()
    }
}

/// Backend-only identity metadata captured at scan time to revalidate `Show in folder`.
///
/// Redacts `Debug` so relative paths and file identities never leak into diagnostics.
#[derive(Clone, PartialEq, Eq)]
pub struct RevealCandidate {
    pub rel_parent: PathBuf,
    pub parent_chain: Vec<FileIdentity>,
    pub file_name: std::ffi::OsString,
    pub file_identity: FileIdentity,
}

impl fmt::Debug for RevealCandidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RevealCandidate(<redacted>)")
    }
}

/// Validated investigation root keeping its absolute path, volume ID, and file identity internal.
#[derive(Clone, PartialEq, Eq)]
pub struct ActivityRootInfo {
    pub label: String,
    pub scope_description: &'static str,
    pub path: PathBuf,
    pub volume_id: VolumeId,
    pub root_identity: FileIdentity,
}

impl fmt::Debug for ActivityRootInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActivityRootInfo")
            .field("label", &self.label)
            .field("path", &"<redacted>")
            .finish()
    }
}

/// Reports whether safe native reveal is supported on this platform.
pub const fn can_reveal_on_current_platform() -> bool {
    cfg!(any(windows, target_os = "macos"))
}

/// Derives a safe short folder display label from a path without exposing parent paths.
pub fn folder_display_label(path: &Path) -> String {
    match path.file_name().and_then(|s| s.to_str()) {
        Some(name) if !name.is_empty() => sanitize_display_label(name),
        _ => "Selected folder".to_string(),
    }
}

/// One ranked result row exposed to the desktop UI (contains no full path or raw file ID).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityRow {
    pub id: String,
    pub label: String,
    pub rel_parent: String,
    pub bucket: ActivityBucket,
    pub relevant_ms: i64,
    pub allocated_bytes: u64,
    pub category: ActivityCategory,
    pub reveal_token: Option<String>,
}

/// Outcome of an investigation run across all qualifying files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityResult {
    pub status: ActivityStatus,
    pub created_bytes: u64,
    pub modified_bytes: u64,
    pub created_count: u64,
    pub modified_count: u64,
    pub unknown_time: u64,
    pub entries_examined: u64,
    pub skips: ActivitySkips,
    pub all_rows: Vec<ActivityRow>,
    pub created_rows: Vec<ActivityRow>,
    pub modified_rows: Vec<ActivityRow>,
    pub reveal_targets: Vec<(String, RevealCandidate)>,
    pub budget_hit: bool,
    pub has_partial_reason: bool,
    pub had_unavailable_birth: bool,
}

impl ActivityResult {
    pub fn cancelled(entries_examined: u64) -> Self {
        Self {
            status: ActivityStatus::Cancelled,
            created_bytes: 0,
            modified_bytes: 0,
            created_count: 0,
            modified_count: 0,
            unknown_time: 0,
            entries_examined,
            skips: ActivitySkips::default(),
            all_rows: Vec::new(),
            created_rows: Vec::new(),
            modified_rows: Vec::new(),
            reveal_targets: Vec::new(),
            budget_hit: false,
            has_partial_reason: false,
            had_unavailable_birth: false,
        }
    }

    pub fn unavailable(entries_examined: u64) -> Self {
        Self {
            status: ActivityStatus::Unavailable,
            created_bytes: 0,
            modified_bytes: 0,
            created_count: 0,
            modified_count: 0,
            unknown_time: 0,
            entries_examined,
            skips: ActivitySkips::default(),
            all_rows: Vec::new(),
            created_rows: Vec::new(),
            modified_rows: Vec::new(),
            reveal_targets: Vec::new(),
            budget_hit: false,
            has_partial_reason: false,
            had_unavailable_birth: false,
        }
    }
}

/// Progress snapshot emitted from the scanner (no per-file names or paths).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActivityProgress {
    pub entries_examined: u64,
    pub elapsed_ms: u64,
}

/// Resource bounds for one investigation scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActivityBudget {
    pub max_entries: u64,
    pub max_duration: Duration,
    pub max_depth: usize,
    pub max_identities: usize,
    pub cancel_check_interval: u64,
}

impl Default for ActivityBudget {
    fn default() -> Self {
        Self {
            max_entries: MAX_SCAN_ENTRIES,
            max_duration: Duration::from_millis(MAX_SCAN_DURATION_MS),
            max_depth: MAX_SCAN_DEPTH,
            max_identities: MAX_DEDUP_IDENTITIES,
            cancel_check_interval: SCAN_CANCEL_CHECK_INTERVAL,
        }
    }
}

/// Internal ranked item ordered so that `BinaryHeap::peek()` yields the worst retained entry.
struct HeapItem {
    sort_label: String,
    stable_key: String,
    row: ActivityRow,
    reveal: Option<RevealCandidate>,
}

fn compare_rank_fields(
    a_alloc: u64,
    a_label: &str,
    a_key: &str,
    b_alloc: u64,
    b_label: &str,
    b_key: &str,
) -> Ordering {
    b_alloc
        .cmp(&a_alloc)
        .then_with(|| a_label.cmp(b_label))
        .then_with(|| a_key.cmp(b_key))
}

impl Eq for HeapItem {}

impl PartialEq for HeapItem {
    fn eq(&self, other: &Self) -> bool {
        self.row.allocated_bytes == other.row.allocated_bytes
            && self.sort_label == other.sort_label
            && self.stable_key == other.stable_key
    }
}

impl Ord for HeapItem {
    fn cmp(&self, other: &Self) -> Ordering {
        compare_rank_fields(
            self.row.allocated_bytes,
            &self.sort_label,
            &self.stable_key,
            other.row.allocated_bytes,
            &other.sort_label,
            &other.stable_key,
        )
    }
}

impl PartialOrd for HeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

struct TopK {
    limit: usize,
    heap: BinaryHeap<HeapItem>,
}

impl TopK {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            heap: BinaryHeap::new(),
        }
    }

    fn push(&mut self, item: HeapItem) {
        if self.limit == 0 {
            return;
        }
        if self.heap.len() < self.limit {
            self.heap.push(item);
            return;
        }
        if let Some(worst) = self.heap.peek() {
            if item.cmp(worst) == Ordering::Less {
                self.heap.pop();
                self.heap.push(item);
            }
        }
    }

    fn into_sorted(self) -> Vec<(ActivityRow, Option<RevealCandidate>)> {
        self.heap
            .into_sorted_vec()
            .into_iter()
            .map(|item| (item.row, item.reveal))
            .collect()
    }
}

struct SeenLink {
    allocated_bytes: u64,
    birth_ms: Option<i64>,
    modified_ms: Option<i64>,
    links: u64,
    id: String,
    display_name: String,
    rel_parent: String,
    sort_label: String,
    stable_key: String,
    category: ActivityCategory,
    reveal: Option<RevealCandidate>,
}

/// Streaming aggregator implementing the exact M23 recent-activity contract.
///
/// Guarantees:
/// - Half-open interval `[from_ms, until_ms)`.
/// - Real birth time wins over modified time even if modified is older or also in range.
/// - Unix `ctime` is never accepted or used.
/// - Hard links are deduplicated strictly by `FileIdentity`; inconsistent observations,
///   missing multi-link identity, `links == 0`, dedup budget overflow, or `u64` sum overflow
///   yield `ActivityStatus::Unavailable`.
/// - Single-link files enter bounded `O(limit)` heaps directly; multi-link identities are
///   capped at `max_identities`.
pub struct ActivityAggregator {
    window: ActivityWindow,
    limit: usize,
    max_identities: usize,
    created_bytes: u64,
    modified_bytes: u64,
    created_count: u64,
    modified_count: u64,
    unknown_time: u64,
    entries_examined: u64,
    skips: ActivitySkips,
    budget_hit: bool,
    had_unavailable_birth: bool,
    invalid: bool,
    seen_links: HashMap<FileIdentity, SeenLink>,
    top_all: TopK,
    top_created: TopK,
    top_modified: TopK,
}

impl ActivityAggregator {
    pub fn new(window: ActivityWindow, limit: usize, max_identities: usize) -> Self {
        let invalid = window.from_ms >= window.until_ms;
        Self {
            window,
            limit,
            max_identities,
            created_bytes: 0,
            modified_bytes: 0,
            created_count: 0,
            modified_count: 0,
            unknown_time: 0,
            entries_examined: 0,
            skips: ActivitySkips::default(),
            budget_hit: false,
            had_unavailable_birth: false,
            invalid,
            seen_links: HashMap::new(),
            top_all: TopK::new(limit),
            top_created: TopK::new(limit),
            top_modified: TopK::new(limit),
        }
    }

    pub fn mark_budget_hit(&mut self) {
        self.budget_hit = true;
    }

    pub fn record_skip(&mut self, kind: ActivityEntryKind) {
        self.entries_examined = self.entries_examined.saturating_add(1);
        match kind {
            ActivityEntryKind::Symlink => {
                self.skips.symlinks = self.skips.symlinks.saturating_add(1)
            }
            ActivityEntryKind::Junction => {
                self.skips.junctions = self.skips.junctions.saturating_add(1)
            }
            ActivityEntryKind::Redirect => {
                self.skips.redirects = self.skips.redirects.saturating_add(1)
            }
            ActivityEntryKind::Placeholder => {
                self.skips.placeholders = self.skips.placeholders.saturating_add(1)
            }
            ActivityEntryKind::Mount => self.skips.mounts = self.skips.mounts.saturating_add(1),
            ActivityEntryKind::Special => self.skips.special = self.skips.special.saturating_add(1),
            ActivityEntryKind::Unreadable => {
                self.skips.unreadable = self.skips.unreadable.saturating_add(1)
            }
            ActivityEntryKind::Regular => {}
        }
    }

    pub fn record_depth_limit(&mut self) {
        self.skips.depth_limit = self.skips.depth_limit.saturating_add(1);
    }

    pub fn record_unreadable_dir(&mut self) {
        self.skips.unreadable = self.skips.unreadable.saturating_add(1);
    }

    pub fn record_observation(&mut self, obs: ActivityObservation) {
        if self.invalid {
            return;
        }
        if obs.kind != ActivityEntryKind::Regular {
            self.record_skip(obs.kind);
            return;
        }
        self.entries_examined = self.entries_examined.saturating_add(1);

        if obs.links == 0 {
            self.invalid = true;
            return;
        }

        if obs.links > 1 || obs.identity.is_some() {
            let Some(id) = obs.identity else {
                self.invalid = true;
                return;
            };
            if let Some(prev) = self.seen_links.get_mut(&id) {
                if prev.allocated_bytes != obs.allocated_bytes
                    || prev.birth_ms != obs.birth_ms
                    || prev.modified_ms != obs.modified_ms
                    || prev.links != obs.links
                {
                    self.invalid = true;
                    return;
                }
                if (obs.sort_label.as_str(), obs.stable_key.as_str())
                    < (prev.sort_label.as_str(), prev.stable_key.as_str())
                {
                    prev.id = obs.id;
                    prev.display_name = obs.display_name;
                    prev.rel_parent = obs.rel_parent;
                    prev.sort_label = obs.sort_label;
                    prev.stable_key = obs.stable_key;
                    prev.category = obs.category;
                    prev.reveal = obs.reveal;
                }
                return;
            }
            if self.seen_links.len() >= self.max_identities {
                self.invalid = true;
                return;
            }
            self.seen_links.insert(
                id,
                SeenLink {
                    allocated_bytes: obs.allocated_bytes,
                    birth_ms: obs.birth_ms,
                    modified_ms: obs.modified_ms,
                    links: obs.links,
                    id: obs.id,
                    display_name: obs.display_name,
                    rel_parent: obs.rel_parent,
                    sort_label: obs.sort_label,
                    stable_key: obs.stable_key,
                    category: obs.category,
                    reveal: obs.reveal,
                },
            );
            return;
        }

        self.apply_unique_file(
            obs.allocated_bytes,
            obs.birth_ms,
            obs.modified_ms,
            obs.id,
            obs.display_name,
            obs.rel_parent,
            obs.sort_label,
            obs.stable_key,
            obs.category,
            obs.reveal,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_unique_file(
        &mut self,
        allocated_bytes: u64,
        birth_ms: Option<i64>,
        modified_ms: Option<i64>,
        id: String,
        display_name: String,
        rel_parent: String,
        sort_label: String,
        stable_key: String,
        category: ActivityCategory,
        reveal: Option<RevealCandidate>,
    ) {
        if birth_ms.is_none() {
            self.had_unavailable_birth = true;
        }
        if birth_ms.is_none() && modified_ms.is_none() {
            self.unknown_time = self.unknown_time.saturating_add(1);
            return;
        }

        let in_window = |t: i64| t >= self.window.from_ms && t < self.window.until_ms;
        let (bucket, relevant_ms) = if birth_ms.is_some_and(in_window) {
            (ActivityBucket::Created, birth_ms.unwrap_or(0))
        } else if modified_ms.is_some_and(in_window) {
            (ActivityBucket::Modified, modified_ms.unwrap_or(0))
        } else {
            return;
        };

        match bucket {
            ActivityBucket::Created => match self.created_bytes.checked_add(allocated_bytes) {
                Some(sum) => {
                    self.created_bytes = sum;
                    self.created_count = self.created_count.saturating_add(1);
                }
                None => {
                    self.invalid = true;
                    return;
                }
            },
            ActivityBucket::Modified => match self.modified_bytes.checked_add(allocated_bytes) {
                Some(sum) => {
                    self.modified_bytes = sum;
                    self.modified_count = self.modified_count.saturating_add(1);
                }
                None => {
                    self.invalid = true;
                    return;
                }
            },
        }

        if self.limit == 0 {
            return;
        }

        let safe_label = sanitize_display_label(&display_name);
        let safe_parent = sanitize_display_label(&rel_parent);
        let row = ActivityRow {
            id,
            label: safe_label,
            rel_parent: safe_parent,
            bucket,
            relevant_ms,
            allocated_bytes,
            category,
            reveal_token: None,
        };

        self.top_all.push(HeapItem {
            sort_label: sort_label.clone(),
            stable_key: stable_key.clone(),
            row: row.clone(),
            reveal: reveal.clone(),
        });
        match bucket {
            ActivityBucket::Created => self.top_created.push(HeapItem {
                sort_label,
                stable_key,
                row,
                reveal,
            }),
            ActivityBucket::Modified => self.top_modified.push(HeapItem {
                sort_label,
                stable_key,
                row,
                reveal,
            }),
        }
    }

    pub fn finalize(mut self, stop: Option<ActivityStopReason>, scan_id: u64) -> ActivityResult {
        if matches!(stop, Some(ActivityStopReason::Cancel)) {
            return ActivityResult::cancelled(self.entries_examined);
        }
        if matches!(stop, Some(ActivityStopReason::Budget)) {
            self.budget_hit = true;
        }
        if self.invalid {
            return ActivityResult::unavailable(self.entries_examined);
        }

        let seen = std::mem::take(&mut self.seen_links);
        for (_, item) in seen {
            self.apply_unique_file(
                item.allocated_bytes,
                item.birth_ms,
                item.modified_ms,
                item.id,
                item.display_name,
                item.rel_parent,
                item.sort_label,
                item.stable_key,
                item.category,
                item.reveal,
            );
            if self.invalid {
                return ActivityResult::unavailable(self.entries_examined);
            }
        }

        let has_partial_reason = self.budget_hit
            || self.skips.unreadable > 0
            || self.skips.depth_limit > 0
            || self.unknown_time > 0;
        let status = if has_partial_reason {
            ActivityStatus::Partial
        } else {
            ActivityStatus::Complete
        };

        // Assign opaque reveal tokens shared by identical rows across All / Created / Modified.
        let mut next_tok: u64 = 0;
        let mut reveal_targets = Vec::new();
        let mut token_by_key: HashMap<String, String> = HashMap::new();

        let mut assign_tokens = |items: Vec<(ActivityRow, Option<RevealCandidate>)>| {
            let mut rows = Vec::with_capacity(items.len());
            for (mut row, reveal) in items {
                if let Some(cand) = reveal {
                    let key = format!("{}\0{}", row.rel_parent, row.id);
                    let tok = token_by_key.entry(key).or_insert_with(|| {
                        next_tok = next_tok.wrapping_add(1);
                        let t = format!("act-{scan_id}-{next_tok}");
                        reveal_targets.push((t.clone(), cand));
                        t
                    });
                    row.reveal_token = Some(tok.clone());
                }
                rows.push(row);
            }
            rows
        };

        let all_rows = assign_tokens(self.top_all.into_sorted());
        let created_rows = assign_tokens(self.top_created.into_sorted());
        let modified_rows = assign_tokens(self.top_modified.into_sorted());

        ActivityResult {
            status,
            created_bytes: self.created_bytes,
            modified_bytes: self.modified_bytes,
            created_count: self.created_count,
            modified_count: self.modified_count,
            unknown_time: self.unknown_time,
            entries_examined: self.entries_examined,
            skips: self.skips,
            all_rows,
            created_rows,
            modified_rows,
            reveal_targets,
            budget_hit: self.budget_hit,
            has_partial_reason,
            had_unavailable_birth: self.had_unavailable_birth,
        }
    }
}

/// Pure helper evaluating a batch of normalized observations against `[from_ms, until_ms)`.
pub fn aggregate_activity(
    window: ActivityWindow,
    limit: usize,
    max_identities: usize,
    observations: Vec<ActivityObservation>,
    stop: Option<ActivityStopReason>,
) -> ActivityResult {
    let mut agg = ActivityAggregator::new(window, limit, max_identities);
    for obs in observations {
        agg.record_observation(obs);
    }
    agg.finalize(stop, 0)
}

/// Helper for bounded progress reporting (default max 4 events/second).
pub struct ProgressThrottle {
    min_interval: Duration,
    started: Instant,
    last_emit: Option<Instant>,
}

impl ProgressThrottle {
    pub fn new(min_interval: Duration) -> Self {
        Self {
            min_interval,
            started: Instant::now(),
            last_emit: None,
        }
    }

    pub fn maybe_emit<F: FnMut(ActivityProgress) + ?Sized>(
        &mut self,
        entries_examined: u64,
        emit: &mut F,
    ) {
        let now = Instant::now();
        let due = match self.last_emit {
            None => true,
            Some(prev) => now.duration_since(prev) >= self.min_interval,
        };
        if due {
            self.last_emit = Some(now);
            let elapsed_ms = u64::try_from(now.duration_since(self.started).as_millis())
                .unwrap_or(MAX_ELAPSED_MS);
            emit(ActivityProgress {
                entries_examined,
                elapsed_ms,
            });
        }
    }

    pub fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(MAX_ELAPSED_MS)
    }
}

/// Converts a Windows `FILETIME` (100ns ticks since 1601-01-01T00:00:00Z) to UTC milliseconds.
/// Returns `None` for non-positive sentinel values or overflow.
pub fn filetime_to_unix_ms(filetime: i64) -> Option<i64> {
    const WINDOWS_TO_UNIX_EPOCH_100NS: i128 = 116_444_736_000_000_000;
    if filetime <= 0 {
        return None;
    }
    let delta = i128::from(filetime) - WINDOWS_TO_UNIX_EPOCH_100NS;
    i64::try_from(delta.div_euclid(10_000)).ok()
}

/// Converts a Unix timestamp `(tv_sec, tv_nsec)` to UTC milliseconds with checked arithmetic.
/// Returns `None` for `(0, 0)` or negative unset sentinels.
pub fn unix_timespec_to_ms(tv_sec: i64, tv_nsec: i64) -> Option<i64> {
    if tv_sec < 0 || (tv_sec == 0 && tv_nsec == 0) || !(0..1_000_000_000).contains(&tv_nsec) {
        return None;
    }
    let ms = i128::from(tv_sec)
        .checked_mul(1_000)?
        .checked_add(i128::from(tv_nsec / 1_000_000))?;
    i64::try_from(ms).ok()
}

/// Checks cancellation token safely for scanner loops.
pub fn check_cancel(cancel: &dyn Cancellation) -> bool {
    cancel.is_cancelled()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_obs(
        id: &str,
        alloc: u64,
        birth_ms: Option<i64>,
        modified_ms: Option<i64>,
        links: u64,
        identity: Option<FileIdentity>,
    ) -> ActivityObservation {
        ActivityObservation {
            id: id.to_string(),
            display_name: id.to_string(),
            rel_parent: String::new(),
            sort_label: id.to_ascii_lowercase(),
            stable_key: id.to_string(),
            kind: ActivityEntryKind::Regular,
            allocated_bytes: alloc,
            logical_bytes: Some(alloc),
            birth_ms,
            modified_ms,
            links,
            identity,
            category: CATEGORY_OTHER,
            reveal: None,
        }
    }

    #[test]
    fn time_windows_validate_presets_and_custom_bounds() {
        let now = 1_700_003_600_000_i64;
        let w1 = ActivityWindow::from_preset(TimeWindowPreset::LastHour, now).unwrap();
        assert_eq!(w1.until_ms - w1.from_ms, 3_600_000);
        let w24 = ActivityWindow::from_preset(TimeWindowPreset::Last24Hours, now).unwrap();
        assert_eq!(w24.until_ms - w24.from_ms, 86_400_000);
        let w7 = ActivityWindow::from_preset(TimeWindowPreset::Last7Days, now).unwrap();
        assert_eq!(w7.until_ms - w7.from_ms, 604_800_000);

        assert_eq!(
            ActivityWindow::custom(now, now, now),
            Err(CoreError::InvalidTimeWindow)
        );
        assert_eq!(
            ActivityWindow::custom(now, now - 1, now),
            Err(CoreError::InvalidTimeWindow)
        );
        assert_eq!(
            ActivityWindow::custom(now - 10, now + 1, now),
            Err(CoreError::FutureTimeWindow)
        );
        assert!(ActivityWindow::custom(now - 10, now, now).is_ok());
    }

    #[test]
    fn timestamp_conversions_handle_epochs_and_sentinels() {
        // 1970-01-01T00:00:00Z in FILETIME ticks.
        assert_eq!(filetime_to_unix_ms(116_444_736_000_000_000), Some(0));
        // 2023-11-14T22:13:20.123Z = 1_700_000_000_123 ms.
        let ft = 116_444_736_000_000_000_i64 + 1_700_000_000_123_i64 * 10_000;
        assert_eq!(filetime_to_unix_ms(ft), Some(1_700_000_000_123));
        assert_eq!(filetime_to_unix_ms(0), None);
        assert_eq!(filetime_to_unix_ms(-5), None);

        assert_eq!(unix_timespec_to_ms(0, 0), None);
        assert_eq!(unix_timespec_to_ms(-1, 0), None);
        assert_eq!(
            unix_timespec_to_ms(1_700_000_000, 123_999_999),
            Some(1_700_000_000_123)
        );
        assert_eq!(unix_timespec_to_ms(1_700_000_000, 1_000_000_000), None);
    }

    #[test]
    fn storage_categories_anchor_known_roots_and_reject_false_positives() {
        let anchors = KnownAppAnchors {
            home_dirs: vec![PathBuf::from("/Users/alex")],
            xdg_cache_homes: vec![PathBuf::from("/tmp/xdg-cache")],
            ollama_model_dirs: vec![],
            cargo_homes: vec![],
            local_app_data_dirs: vec![],
        };

        // On Windows host, test Xcode DerivedData through recognition::classify_with_rules for macOS too.
        assert_eq!(
            crate::recognition::classify_with_rules(
                Path::new("/Users/alex/Library/Developer/Xcode/DerivedData/App/Build/a.o"),
                &anchors,
                false,
                crate::recognition::RecognitionPlatform::Macos,
            )
            .id,
            "xcode-derived-data"
        );
        assert_eq!(
            classify_storage_category(
                Path::new("/Users/alex/.ollama/models/blobs/sha256-abc"),
                &anchors,
                false
            )
            .id,
            "ollama-models"
        );
        assert_eq!(
            classify_storage_category(
                Path::new("/Users/alex/.cache/huggingface/hub/model.bin"),
                &anchors,
                false
            )
            .id,
            "huggingface-cache"
        );
        assert_eq!(
            classify_storage_category(
                Path::new("/tmp/xdg-cache/huggingface/datasets/data.bin"),
                &anchors,
                false
            )
            .id,
            "huggingface-cache"
        );
        assert_eq!(
            classify_storage_category(
                Path::new("/Users/alex/code/app/node_modules/pkg/index.js"),
                &anchors,
                false
            )
            .id,
            "node-modules"
        );
        // False positives must fall back to Other files.
        assert_eq!(
            classify_storage_category(
                Path::new("/Users/alex/my-node_modules-backup/index.js"),
                &anchors,
                false
            )
            .id,
            "other"
        );
        assert_eq!(
            classify_storage_category(Path::new("/Users/alex/Chrome/data.bin"), &anchors, false).id,
            "other"
        );
        assert_eq!(
            classify_storage_category(
                Path::new("/Users/alex/fake/DerivedData/App/a.o"),
                &anchors,
                false
            )
            .id,
            "other"
        );
        assert_eq!(
            classify_storage_category(
                Path::new("/Users/alex/fake/.ollama/models/blob"),
                &anchors,
                false
            )
            .id,
            "other"
        );
        assert_eq!(
            classify_storage_category(
                Path::new("/Users/alex/fake/huggingface/weights.bin"),
                &anchors,
                false
            )
            .id,
            "other"
        );
        // Archives & video.
        assert_eq!(
            classify_storage_category(Path::new("/Users/alex/Downloads/a.tar.gz"), &anchors, false)
                .id,
            "archives"
        );
        assert_eq!(
            classify_storage_category(Path::new("/Users/alex/Downloads/clip.MKV"), &anchors, false)
                .id,
            "video"
        );
        // File named node_modules is not a node_modules directory.
        assert_eq!(
            classify_storage_category(Path::new("/Users/alex/node_modules"), &anchors, false).id,
            "other"
        );
        // Windows case-insensitivity.
        let win_anchors = KnownAppAnchors {
            home_dirs: vec![PathBuf::from(r"C:\Users\Alex")],
            ..Default::default()
        };
        assert_eq!(
            classify_storage_category(
                Path::new(r"c:\users\alex\.OLLAMA\Models\blobs\m"),
                &win_anchors,
                true
            )
            .id,
            "ollama-models"
        );
        assert_eq!(
            classify_storage_category(
                Path::new(r"C:\work\NODE_MODULES\pkg\a.js"),
                &win_anchors,
                true
            )
            .id,
            "node-modules"
        );
    }

    #[test]
    fn sanitize_display_label_neutralizes_control_and_bidi_chars() {
        let evil = "report\u{202E}fdp.exe\n\0\u{2066}x";
        let clean = sanitize_display_label(evil);
        assert!(!clean.contains('\u{202E}'));
        assert!(!clean.contains('\u{2066}'));
        assert!(!clean.contains('\n'));
        assert!(!clean.contains('\0'));
        assert!(clean.contains('\u{FFFD}'));
    }

    #[test]
    fn independent_filter_top_k_retains_largest_per_bucket() {
        let window = ActivityWindow {
            from_ms: 1000,
            until_ms: 2000,
        };
        let obs = vec![
            mk_obs("c1", 900, Some(1500), Some(1500), 1, None),
            mk_obs("c2", 800, Some(1500), Some(1500), 1, None),
            mk_obs("c3", 100, Some(1500), Some(1500), 1, None),
            mk_obs("m1", 50, Some(500), Some(1500), 1, None),
            mk_obs("m2", 40, Some(500), Some(1500), 1, None),
        ];
        let res = aggregate_activity(window, 2, 100, obs, None);
        assert_eq!(res.status, ActivityStatus::Complete);
        assert_eq!(res.created_bytes, 1800);
        assert_eq!(res.modified_bytes, 90);
        assert_eq!(res.created_count, 3);
        assert_eq!(res.modified_count, 2);
        assert_eq!(
            res.all_rows
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            vec!["c1", "c2"]
        );
        assert_eq!(
            res.created_rows
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            vec!["c1", "c2"]
        );
        assert_eq!(
            res.modified_rows
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            vec!["m1", "m2"]
        );
    }

    #[test]
    fn unresolved_links_zero_links_and_dedup_cap_fail_unavailable() {
        let window = ActivityWindow {
            from_ms: 1000,
            until_ms: 2000,
        };
        let r1 = aggregate_activity(
            window,
            10,
            10,
            vec![mk_obs("a", 100, Some(1500), None, 2, None)],
            None,
        );
        assert_eq!(r1.status, ActivityStatus::Unavailable);

        let r2 = aggregate_activity(
            window,
            10,
            10,
            vec![mk_obs("a", 100, Some(1500), None, 0, None)],
            None,
        );
        assert_eq!(r2.status, ActivityStatus::Unavailable);

        let r3 = aggregate_activity(
            window,
            10,
            1,
            vec![
                mk_obs("a", 100, Some(1500), None, 2, Some(FileIdentity::new(1, 1))),
                mk_obs("b", 100, Some(1500), None, 2, Some(FileIdentity::new(1, 2))),
            ],
            None,
        );
        assert_eq!(r3.status, ActivityStatus::Unavailable);
    }
}
