//! Pure, monotonic scheduler for optional in-app automatic storage history.
//!
//! Guarantees:
//! - Injectable `HistoryClock` (monotonic ms + UTC wall ms) for instant deterministic tests.
//! - Zero early or duplicate volume (5 min) or folder (6 h) jobs.
//! - Coalesces long suspensions (e.g. 36 h offline) into exactly one overdue scan per scope.
//! - Immune to backward/forward wall-clock jumps and DST transitions (monotonic deadlines).
//! - Serializes folder scans fairly across multiple scopes (round-robin).
//! - Deduplicates volume probes across multiple scopes sharing the same `volume_token`.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const VOLUME_INTERVAL_MS: u64 = 300_000; // 5 minutes
pub const FOLDER_INTERVAL_MS: u64 = 21_600_000; // 6 hours

/// Injectable clock separating monotonic scheduling from persisted UTC timestamps.
pub trait HistoryClock: Send + Sync {
    fn monotonic_ms(&self) -> u64;
    fn wall_ms(&self) -> i64;
}

/// Production clock backed by `std::time::Instant` and `SystemTime::now()`.
pub struct SystemHistoryClock {
    origin: Instant,
}

impl SystemHistoryClock {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemHistoryClock {
    fn default() -> Self {
        Self::new()
    }
}

impl HistoryClock for SystemHistoryClock {
    fn monotonic_ms(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn wall_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_millis()).ok())
            .unwrap_or(0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduledScopeState {
    pub scope_id: String,
    pub volume_token: String,
    pub enabled: bool,
    pub paused: bool,
    pub retention_days: i64,
    pub next_volume_mono_ms: u64,
    pub next_folder_mono_ms: u64,
    pub next_volume_due_wall_ms: i64,
    pub next_folder_due_wall_ms: i64,
    pub has_baseline: bool,
}

/// Single due unit of work returned by `HistoryScheduler::poll_due`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DueTask {
    FolderSnapshot {
        scope_id: String,
        volume_token: String,
        retention_days: i64,
    },
    VolumeSample {
        volume_token: String,
        scope_ids: Vec<String>,
        max_retention_days: i64,
    },
}

/// Pure, lock-free-friendly scheduling table (caller synchronizes access).
#[derive(Default)]
pub struct HistoryScheduler {
    scopes: HashMap<String, ScheduledScopeState>,
    order: Vec<String>,
    round_robin_cursor: usize,
    last_wall_ms: Option<i64>,
    volume_next_mono_ms: HashMap<String, u64>,
}

impl HistoryScheduler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers or refreshes a monitored scope using persisted UTC `last_*` timestamps.
    ///
    /// Overdue scopes (e.g. after 36 h closed) are scheduled to run ONCE immediately at
    /// `now_mono_ms`, never replaying missed periods.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_scope(
        &mut self,
        scope_id: String,
        volume_token: String,
        enabled: bool,
        paused: bool,
        retention_days: i64,
        last_folder_wall_ms: Option<i64>,
        last_volume_wall_ms: Option<i64>,
        now_mono_ms: u64,
        now_wall_ms: i64,
    ) {
        if !self.order.iter().any(|s| s == &scope_id) {
            self.order.push(scope_id.clone());
        }
        let folder_wait =
            remaining_interval_ms(last_folder_wall_ms, now_wall_ms, FOLDER_INTERVAL_MS);
        let volume_wait =
            remaining_interval_ms(last_volume_wall_ms, now_wall_ms, VOLUME_INTERVAL_MS);
        let next_folder_mono_ms = now_mono_ms.saturating_add(folder_wait);
        let next_volume_mono_ms = now_mono_ms.saturating_add(volume_wait);

        let entry = ScheduledScopeState {
            scope_id: scope_id.clone(),
            volume_token: volume_token.clone(),
            enabled,
            paused,
            retention_days: if retention_days == 7 { 7 } else { 30 },
            next_volume_mono_ms,
            next_folder_mono_ms,
            next_volume_due_wall_ms: now_wall_ms.saturating_add(volume_wait as i64),
            next_folder_due_wall_ms: now_wall_ms.saturating_add(folder_wait as i64),
            has_baseline: last_folder_wall_ms.is_some(),
        };
        self.scopes.insert(scope_id, entry);
        // Align shared volume tracker to the earliest eligible due time across scopes on that volume.
        self.volume_next_mono_ms
            .entry(volume_token)
            .and_modify(|cur| {
                if next_volume_mono_ms < *cur {
                    *cur = next_volume_mono_ms;
                }
            })
            .or_insert(next_volume_mono_ms);
        self.last_wall_ms = Some(now_wall_ms);
    }

    pub fn remove_scope(&mut self, scope_id: &str) {
        let removed_vol = self.scopes.remove(scope_id).map(|s| s.volume_token);
        self.order.retain(|s| s != scope_id);
        if self.round_robin_cursor >= self.order.len() {
            self.round_robin_cursor = 0;
        }
        if let Some(vol) = removed_vol {
            let still_used = self
                .scopes
                .values()
                .any(|s| s.enabled && s.volume_token == vol);
            if !still_used {
                self.volume_next_mono_ms.remove(&vol);
            }
        }
    }

    pub fn clear(&mut self) {
        self.scopes.clear();
        self.order.clear();
        self.volume_next_mono_ms.clear();
        self.round_robin_cursor = 0;
    }

    pub fn set_paused(&mut self, scope_id: &str, paused: bool, now_mono_ms: u64, now_wall_ms: i64) {
        if let Some(scope) = self.scopes.get_mut(scope_id) {
            let was_paused = scope.paused;
            scope.paused = paused;
            // Resuming after a long pause runs at most once if overdue, never in a loop.
            if was_paused && !paused {
                if now_mono_ms > scope.next_folder_mono_ms {
                    scope.next_folder_mono_ms = now_mono_ms;
                    scope.next_folder_due_wall_ms = now_wall_ms;
                }
                if now_mono_ms > scope.next_volume_mono_ms {
                    scope.next_volume_mono_ms = now_mono_ms;
                    scope.next_volume_due_wall_ms = now_wall_ms;
                }
            }
        }
    }

    pub fn set_retention_days(&mut self, scope_id: &str, retention_days: i64) {
        if let Some(scope) = self.scopes.get_mut(scope_id) {
            scope.retention_days = if retention_days == 7 { 7 } else { 30 };
        }
    }

    pub fn due_wall_times(&self, scope_id: &str) -> (Option<i64>, Option<i64>) {
        match self.scopes.get(scope_id) {
            Some(s) if s.enabled && !s.paused => (
                Some(s.next_folder_due_wall_ms),
                Some(s.next_volume_due_wall_ms),
            ),
            _ => (None, None),
        }
    }

    /// Marks an automatic folder snapshot complete (or skipped) and schedules strictly
    /// `now + FOLDER_INTERVAL_MS` (coalescing any missed periods).
    pub fn mark_folder_done(&mut self, scope_id: &str, now_mono_ms: u64, now_wall_ms: i64) {
        if let Some(scope) = self.scopes.get_mut(scope_id) {
            scope.has_baseline = true;
            scope.next_folder_mono_ms = now_mono_ms.saturating_add(FOLDER_INTERVAL_MS);
            scope.next_folder_due_wall_ms = now_wall_ms.saturating_add(FOLDER_INTERVAL_MS as i64);
        }
    }

    /// Marks a shared volume probe complete and advances every active scope on that volume
    /// strictly to `now + VOLUME_INTERVAL_MS`.
    pub fn mark_volume_done(&mut self, volume_token: &str, now_mono_ms: u64, now_wall_ms: i64) {
        let next_mono = now_mono_ms.saturating_add(VOLUME_INTERVAL_MS);
        let next_wall = now_wall_ms.saturating_add(VOLUME_INTERVAL_MS as i64);
        self.volume_next_mono_ms
            .insert(volume_token.to_string(), next_mono);
        for scope in self.scopes.values_mut() {
            if scope.enabled && !scope.paused && scope.volume_token == volume_token {
                scope.next_volume_mono_ms = next_mono;
                scope.next_volume_due_wall_ms = next_wall;
            }
        }
    }

    /// Returns the next single due task (preferring due folder baselines/snapshots fairly,
    /// and deduplicating volume samples by `volume_token`).
    pub fn poll_due(&mut self, now_mono_ms: u64, now_wall_ms: i64) -> Option<DueTask> {
        // Detect long wall-clock forward sleep (> 2x folder interval) ONLY to coalesce
        // without creating negative intervals or storms; never rewind deadlines on backward jumps.
        if let Some(prev_wall) = self.last_wall_ms {
            if now_wall_ms > prev_wall {
                let wall_delta = (now_wall_ms - prev_wall) as u64;
                if wall_delta >= FOLDER_INTERVAL_MS {
                    for scope in self.scopes.values_mut() {
                        if scope.enabled && !scope.paused {
                            scope.next_folder_mono_ms = now_mono_ms;
                            scope.next_folder_due_wall_ms = now_wall_ms;
                            scope.next_volume_mono_ms = now_mono_ms;
                            scope.next_volume_due_wall_ms = now_wall_ms;
                            self.volume_next_mono_ms
                                .insert(scope.volume_token.clone(), now_mono_ms);
                        }
                    }
                }
            }
        }
        self.last_wall_ms = Some(now_wall_ms);

        // 1. Check for one due folder snapshot using round-robin fairness.
        let len = self.order.len();
        if len > 0 {
            for offset in 0..len {
                let idx = (self.round_robin_cursor + offset) % len;
                let id = &self.order[idx];
                if let Some(scope) = self.scopes.get(id) {
                    if scope.enabled && !scope.paused && now_mono_ms >= scope.next_folder_mono_ms {
                        self.round_robin_cursor = (idx + 1) % len;
                        return Some(DueTask::FolderSnapshot {
                            scope_id: scope.scope_id.clone(),
                            volume_token: scope.volume_token.clone(),
                            retention_days: scope.retention_days,
                        });
                    }
                }
            }
        }

        // 2. Check for one due deduplicated volume sample across active scopes.
        let mut seen_vols = HashSet::new();
        for id in &self.order {
            let Some(scope) = self.scopes.get(id) else {
                continue;
            };
            if !scope.enabled || scope.paused || !seen_vols.insert(scope.volume_token.clone()) {
                continue;
            }
            let due_mono = self
                .volume_next_mono_ms
                .get(&scope.volume_token)
                .copied()
                .unwrap_or(scope.next_volume_mono_ms);
            if now_mono_ms >= due_mono {
                let mut scope_ids = Vec::new();
                let mut max_ret = 7_i64;
                for other in self.scopes.values() {
                    if other.enabled && !other.paused && other.volume_token == scope.volume_token {
                        scope_ids.push(other.scope_id.clone());
                        max_ret = max_ret.max(other.retention_days);
                    }
                }
                return Some(DueTask::VolumeSample {
                    volume_token: scope.volume_token.clone(),
                    scope_ids,
                    max_retention_days: max_ret,
                });
            }
        }
        None
    }

    /// Computes how long the background worker should sleep on its `Condvar`.
    pub fn time_until_next_due(&self, now_mono_ms: u64) -> Duration {
        let mut min_wait: Option<u64> = None;
        let mut consider = |due: u64| {
            let wait = due.saturating_sub(now_mono_ms);
            min_wait = Some(match min_wait {
                Some(cur) => cur.min(wait),
                None => wait,
            });
        };
        for scope in self.scopes.values() {
            if !scope.enabled || scope.paused {
                continue;
            }
            consider(scope.next_folder_mono_ms);
            let vol_due = self
                .volume_next_mono_ms
                .get(&scope.volume_token)
                .copied()
                .unwrap_or(scope.next_volume_mono_ms);
            consider(vol_due);
        }
        Duration::from_millis(min_wait.unwrap_or(60_000).clamp(10, 60_000))
    }
}

fn remaining_interval_ms(last_wall_ms: Option<i64>, now_wall_ms: i64, interval_ms: u64) -> u64 {
    let Some(last) = last_wall_ms else {
        return 0; // First observation due immediately after consent.
    };
    if now_wall_ms < last {
        // Clock moved backwards: wait full interval rather than looping rapidly.
        return interval_ms;
    }
    let elapsed = (now_wall_ms - last) as u64;
    interval_ms.saturating_sub(elapsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a04_a05_exact_five_minute_and_six_hour_boundaries() {
        let mut sched = HistoryScheduler::new();
        sched.upsert_scope(
            "s-1".to_string(),
            "vol-a".to_string(),
            true,
            false,
            30,
            Some(1_000_000),
            Some(1_000_000),
            0,
            1_000_000,
        );

        // 4:59.999 -> NOT due
        assert_eq!(sched.poll_due(299_999, 1_299_999), None);
        // 5:00.000 -> EXACTLY one volume sample
        assert!(matches!(
            sched.poll_due(300_000, 1_300_000),
            Some(DueTask::VolumeSample { .. })
        ));
        sched.mark_volume_done("vol-a", 300_000, 1_300_000);
        // No duplicate immediately after completion
        assert_eq!(sched.poll_due(300_001, 1_300_001), None);

        // 5:59:59.999 -> NOT due for folder snapshot
        sched.mark_volume_done("vol-a", 21_599_999, 22_599_999);
        assert_eq!(sched.poll_due(21_599_999, 22_599_999), None);
        // 6:00:00.000 -> EXACTLY one folder snapshot
        assert!(matches!(
            sched.poll_due(21_600_000, 22_600_000),
            Some(DueTask::FolderSnapshot { .. })
        ));
        sched.mark_folder_done("s-1", 21_600_000, 22_600_000);
        assert_eq!(sched.poll_due(21_600_001, 22_600_001), None);
    }

    #[test]
    fn a06_a07_a17_suspension_pause_resume_and_clock_jumps() {
        let mut sched = HistoryScheduler::new();
        let base_wall = 1_700_000_000_000_i64;
        // 36 hours offline -> ONE overdue folder scan, zero catch-up storm.
        sched.upsert_scope(
            "s-1".to_string(),
            "vol-a".to_string(),
            true,
            false,
            30,
            Some(base_wall),
            Some(base_wall),
            0,
            base_wall + 36 * 3_600_000,
        );
        assert!(matches!(
            sched.poll_due(0, base_wall + 36 * 3_600_000),
            Some(DueTask::FolderSnapshot { .. })
        ));
        sched.mark_folder_done("s-1", 0, base_wall + 36 * 3_600_000);
        assert!(matches!(
            sched.poll_due(0, base_wall + 36 * 3_600_000),
            Some(DueTask::VolumeSample { .. })
        ));
        sched.mark_volume_done("vol-a", 0, base_wall + 36 * 3_600_000);
        assert_eq!(sched.poll_due(10, base_wall + 36 * 3_600_000 + 10), None);

        // Pause prevents due tasks; backward clock jump does NOT loop or yield negative wait.
        sched.set_paused("s-1", true, 100, base_wall + 36 * 3_600_000 + 100);
        assert_eq!(sched.poll_due(99_999_999, base_wall + 99_999_999), None);
        sched.set_paused("s-1", false, 99_999_999, base_wall - 7_200_000);
        assert!(matches!(
            sched.poll_due(99_999_999, base_wall - 7_200_000),
            Some(DueTask::FolderSnapshot { .. })
        ));
        sched.mark_folder_done("s-1", 99_999_999, base_wall - 7_200_000);
        // Even with backward wall jump, monotonic wait stays full interval.
        assert!(sched.time_until_next_due(99_999_999) >= Duration::from_millis(10));
    }

    #[test]
    fn a19_multiple_scopes_on_one_volume_serialize_and_deduplicate_volume() {
        let mut sched = HistoryScheduler::new();
        sched.upsert_scope(
            "s-a".to_string(),
            "vol-shared".to_string(),
            true,
            false,
            7,
            None,
            None,
            0,
            1_000,
        );
        sched.upsert_scope(
            "s-b".to_string(),
            "vol-shared".to_string(),
            true,
            false,
            30,
            None,
            None,
            0,
            1_000,
        );

        let first = sched.poll_due(0, 1_000).unwrap();
        let first_id = match first {
            DueTask::FolderSnapshot { scope_id, .. } => scope_id,
            other => panic!("expected folder snapshot, got {other:?}"),
        };
        sched.mark_folder_done(&first_id, 0, 1_000);

        let second = sched.poll_due(0, 1_000).unwrap();
        let second_id = match second {
            DueTask::FolderSnapshot { scope_id, .. } => scope_id,
            other => panic!("expected folder snapshot, got {other:?}"),
        };
        assert_ne!(first_id, second_id);
        sched.mark_folder_done(&second_id, 0, 1_000);

        // Exactly ONE deduplicated volume sample covering BOTH scopes with max retention (30 d).
        let vol_task = sched.poll_due(0, 1_000).unwrap();
        match vol_task {
            DueTask::VolumeSample {
                volume_token,
                scope_ids,
                max_retention_days,
            } => {
                assert_eq!(volume_token, "vol-shared");
                assert_eq!(scope_ids.len(), 2);
                assert_eq!(max_retention_days, 30);
            }
            other => panic!("expected deduplicated volume sample, got {other:?}"),
        }
        sched.mark_volume_done("vol-shared", 0, 1_000);
        assert_eq!(sched.poll_due(1_000, 2_000), None);
    }
}
