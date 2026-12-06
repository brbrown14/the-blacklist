//! The demand signal (`search.md`, "Demand signal"): band-page views and
//! analysis requests are counted in memory per entity and flushed to
//! `entity.search_demand` every 60 s through `bump_search_demand`. Search
//! result impressions are not counted, crawlers are not counted, and one
//! client counts once per entity per flush window.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use uuid::Uuid;

use super::identity::ClientInfo;

/// Seconds between flushes.
pub const FLUSH_SECS: u64 = 60;
/// Entities tracked per window; beyond it new entities are dropped until
/// the next flush.
const MAX_ENTITIES: usize = 50_000;
/// Most a single entity can gain per window.
const MAX_PER_ENTITY: i32 = 1_000;

#[derive(Debug, Default)]
struct Window {
    counts: HashMap<Uuid, i32>,
    seen: HashSet<([u8; 32], Uuid)>,
}

/// In-memory demand counters.
#[derive(Debug, Default)]
pub struct DemandCounter {
    window: Mutex<Window>,
}

impl DemandCounter {
    /// An empty counter.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Counts one page view of `entity` by `client`.
    pub fn page_view(&self, entity: Uuid, client: &ClientInfo) {
        if client.is_bot {
            return;
        }
        self.add(entity, Some(client.hash), 1);
    }

    /// Counts an analysis request that the caller found to be a new distinct
    /// client for the entity today (capped per entity per day by the caller).
    pub fn request(&self, entity: Uuid) {
        self.add(entity, None, 1);
    }

    fn add(&self, entity: Uuid, client_hash: Option<[u8; 32]>, n: i32) {
        let Ok(mut w) = self.window.lock() else {
            return;
        };
        if let Some(hash) = client_hash {
            if w.seen.len() >= MAX_ENTITIES * 4 || !w.seen.insert((hash, entity)) {
                return;
            }
        }
        if w.counts.len() >= MAX_ENTITIES && !w.counts.contains_key(&entity) {
            return;
        }
        let slot = w.counts.entry(entity).or_insert(0);
        *slot = (*slot + n).min(MAX_PER_ENTITY);
    }

    /// Takes the counts of the window and starts a new one. The two vectors
    /// are parallel (`bump_search_demand(ids, counts)`).
    #[must_use]
    pub fn drain(&self) -> (Vec<Uuid>, Vec<i32>) {
        let Ok(mut w) = self.window.lock() else {
            return (Vec::new(), Vec::new());
        };
        let counts = std::mem::take(&mut w.counts);
        w.seen.clear();
        counts.into_iter().unzip()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(n: u8, is_bot: bool) -> ClientInfo {
        ClientInfo {
            key: format!("4:192.0.2.{n}"),
            hash: [n; 32],
            is_bot,
        }
    }

    #[test]
    fn one_client_counts_once_per_entity_per_window() {
        let d = DemandCounter::new();
        let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
        d.page_view(a, &client(1, false));
        d.page_view(a, &client(1, false));
        d.page_view(a, &client(2, false));
        d.page_view(b, &client(1, false));
        d.page_view(b, &client(9, true));
        let (ids, counts) = d.drain();
        let got: HashMap<Uuid, i32> = ids.into_iter().zip(counts).collect();
        assert_eq!(got.get(&a), Some(&2));
        assert_eq!(got.get(&b), Some(&1));
        // A new window starts empty and counts the same client again.
        assert!(d.drain().0.is_empty());
        d.page_view(a, &client(1, false));
        assert_eq!(d.drain().1, vec![1]);
    }

    #[test]
    fn requests_add_up() {
        let d = DemandCounter::new();
        let a = Uuid::now_v7();
        d.request(a);
        d.request(a);
        assert_eq!(d.drain().1, vec![2]);
    }
}
