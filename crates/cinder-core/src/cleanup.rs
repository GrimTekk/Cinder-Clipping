//! Storage cleanup planning. Pure logic: given the library's items and the
//! rules, decide what to delete. The caller does the actual deleting.

use serde::{Deserialize, Serialize};
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Clip,
    Session,
    Screenshot,
    BufferTemp,
}

impl MediaKind {
    pub const ALL: [MediaKind; 4] = [MediaKind::Clip, MediaKind::Session, MediaKind::Screenshot, MediaKind::BufferTemp];

    pub fn label(self) -> &'static str {
        match self {
            MediaKind::Clip => "Clips",
            MediaKind::Session => "Sessions",
            MediaKind::Screenshot => "Screenshots",
            MediaKind::BufferTemp => "Buffer temp",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StoredItem {
    pub id: u64,
    pub kind: MediaKind,
    pub bytes: u64,
    pub created: SystemTime,
    pub starred: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CleanupRules {
    /// Total cap across clips, sessions and screenshots, in GB. `None` = no cap.
    pub max_total_gb: Option<f64>,
    /// Kinds deleted first when over the cap, in order.
    pub cap_order: Vec<MediaKind>,
    pub delete_sessions_older_than_days: Option<u32>,
    pub delete_clips_older_than_days: Option<u32>,
    pub clear_temp_on_exit: bool,
    /// Move to the system trash instead of deleting permanently.
    pub use_trash: bool,
}

impl Default for CleanupRules {
    fn default() -> Self {
        Self {
            max_total_gb: None,
            cap_order: vec![MediaKind::Session, MediaKind::Clip, MediaKind::Screenshot],
            delete_sessions_older_than_days: None,
            delete_clips_older_than_days: None,
            clear_temp_on_exit: true,
            use_trash: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    TooOld,
    OverCap,
}

/// What a cleanup will do.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Plan {
    /// `(item id, reason)` for each item to delete. Starred items and buffer
    /// temp files are never included.
    pub delete: Vec<(u64, Reason)>,
    /// Set when the storage cap can't be met without deleting starred items
    /// (which never happens): how far over the cap storage stays.
    pub shortfall: Option<Shortfall>,
}

/// Storage stays over the cap because what's left is protected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shortfall {
    /// Bytes over the cap once everything that may go has gone.
    pub over_by: u64,
    /// Starred items, and their size, that are being kept.
    pub starred: usize,
    pub starred_bytes: u64,
}

/// Decide what to delete. Starred items are never deleted, whatever the
/// rules say; when the cap can only be met by deleting them, the plan says so
/// in `shortfall` instead.
pub fn plan(items: &[StoredItem], rules: &CleanupRules, now: SystemTime) -> Plan {
    let day = Duration::from_secs(86_400);
    let older_than = |item: &StoredItem, days: Option<u32>| match days {
        Some(d) => now.duration_since(item.created).unwrap_or_default() > day * d,
        None => false,
    };

    let mut doomed: Vec<(u64, Reason)> = Vec::new();
    let mut shortfall = None;
    let mut remaining: Vec<&StoredItem> = Vec::new();

    for item in items.iter().filter(|i| i.kind != MediaKind::BufferTemp) {
        let too_old = !item.starred
            && match item.kind {
                MediaKind::Session => older_than(item, rules.delete_sessions_older_than_days),
                MediaKind::Clip => older_than(item, rules.delete_clips_older_than_days),
                _ => false,
            };
        if too_old {
            doomed.push((item.id, Reason::TooOld));
        } else {
            remaining.push(item);
        }
    }

    if let Some(cap_gb) = rules.max_total_gb {
        let cap = (cap_gb * 1e9) as u64;
        let mut total: u64 = remaining.iter().map(|i| i.bytes).sum();
        if total > cap {
            // Oldest first within each kind, kinds in the configured order.
            let rank = |k: MediaKind| rules.cap_order.iter().position(|o| *o == k).unwrap_or(usize::MAX);
            let mut candidates: Vec<&&StoredItem> =
                remaining.iter().filter(|i| !i.starred && rank(i.kind) != usize::MAX).collect();
            candidates.sort_by_key(|i| (rank(i.kind), i.created));
            for item in candidates {
                if total <= cap {
                    break;
                }
                total -= item.bytes;
                doomed.push((item.id, Reason::OverCap));
            }
            if total > cap {
                let starred: Vec<&&StoredItem> = remaining.iter().filter(|i| i.starred).collect();
                shortfall = Some(Shortfall { over_by: total - cap, starred: starred.len(), starred_bytes: starred.iter().map(|i| i.bytes).sum() });
            }
        }
    }
    debug_assert!(doomed.iter().all(|(id, _)| items.iter().any(|i| i.id == *id && !i.starred)));
    Plan { delete: doomed, shortfall }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;

    fn item(id: u64, kind: MediaKind, gb: u64, days_old: u64, starred: bool, now: SystemTime) -> StoredItem {
        StoredItem { id, kind, bytes: gb * GB, created: now - Duration::from_secs(days_old * 86_400), starred }
    }

    #[test]
    fn age_rule_skips_starred() {
        let now = SystemTime::now();
        let items = [
            item(1, MediaKind::Session, 1, 40, false, now),
            item(2, MediaKind::Session, 1, 40, true, now),
            item(3, MediaKind::Session, 1, 5, false, now),
            item(4, MediaKind::Clip, 1, 400, false, now),
        ];
        let rules = CleanupRules { delete_sessions_older_than_days: Some(30), ..Default::default() };
        assert_eq!(plan(&items, &rules, now).delete, vec![(1, Reason::TooOld)]);
    }

    #[test]
    fn cap_deletes_sessions_first_oldest_first() {
        let now = SystemTime::now();
        let items = [
            item(1, MediaKind::Clip, 3, 50, false, now),
            item(2, MediaKind::Session, 4, 10, false, now),
            item(3, MediaKind::Session, 4, 20, false, now),
            item(4, MediaKind::Session, 4, 30, true, now),
            item(5, MediaKind::BufferTemp, 50, 1, false, now),
        ];
        // Total (excluding temp) = 15 GB, cap 8 GB: drop session 3 (older) then session 2.
        let rules = CleanupRules { max_total_gb: Some(8.0), ..Default::default() };
        let p = plan(&items, &rules, now);
        assert_eq!(p.delete, vec![(3, Reason::OverCap), (2, Reason::OverCap)]);
        assert_eq!(p.shortfall, None);
    }

    #[test]
    fn starred_items_are_kept_and_the_shortfall_reported() {
        let now = SystemTime::now();
        let items = [
            item(1, MediaKind::Clip, 4, 50, true, now),
            item(2, MediaKind::Clip, 4, 40, true, now),
            item(3, MediaKind::Session, 3, 30, false, now),
            item(4, MediaKind::Screenshot, 1, 30, false, now),
        ];
        // 12 GB against a 5 GB cap: everything unstarred goes and it is still
        // 3 GB over, held by two starred clips.
        let rules = CleanupRules { max_total_gb: Some(5.0), delete_clips_older_than_days: Some(1), ..Default::default() };
        let p = plan(&items, &rules, now);
        assert_eq!(p.delete, vec![(3, Reason::OverCap), (4, Reason::OverCap)]);
        assert_eq!(p.shortfall, Some(Shortfall { over_by: 3 * GB, starred: 2, starred_bytes: 8 * GB }));
    }

    #[test]
    fn nothing_to_do_under_cap() {
        let now = SystemTime::now();
        let items = [item(1, MediaKind::Clip, 1, 1, false, now)];
        let rules = CleanupRules { max_total_gb: Some(10.0), ..Default::default() };
        assert_eq!(plan(&items, &rules, now), Plan::default());
    }
}
