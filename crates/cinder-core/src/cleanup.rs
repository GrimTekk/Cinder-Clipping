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

/// Returns `(item id, reason)` for each item to delete. Starred items and
/// buffer temp files are never included.
pub fn plan(items: &[StoredItem], rules: &CleanupRules, now: SystemTime) -> Vec<(u64, Reason)> {
    let day = Duration::from_secs(86_400);
    let older_than = |item: &StoredItem, days: Option<u32>| match days {
        Some(d) => now.duration_since(item.created).unwrap_or_default() > day * d,
        None => false,
    };

    let mut doomed: Vec<(u64, Reason)> = Vec::new();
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
        }
    }
    doomed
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
        assert_eq!(plan(&items, &rules, now), vec![(1, Reason::TooOld)]);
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
        assert_eq!(plan(&items, &rules, now), vec![(3, Reason::OverCap), (2, Reason::OverCap)]);
    }

    #[test]
    fn nothing_to_do_under_cap() {
        let now = SystemTime::now();
        let items = [item(1, MediaKind::Clip, 1, 1, false, now)];
        let rules = CleanupRules { max_total_gb: Some(10.0), ..Default::default() };
        assert!(plan(&items, &rules, now).is_empty());
    }
}
