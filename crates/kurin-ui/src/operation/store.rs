//! Deduplicated, sequence-ordered event store for a single operation.
//!
//! Tail appends (`seq > max_seq`) take the fast O(1) amortized path.
//! Out-of-order or backward-paginated inserts (`seq < max_seq`) merge sorted
//! and report `prepended = true` so derived models can rebuild cleanly.

use std::collections::HashSet;

use kurin_api::events::Envelope;

/// Outcome of inserting one or more events into [`OperationEventStore`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InsertResult {
    /// Number of newly inserted events (duplicate `seq` values are dropped).
    pub added: usize,
    /// True when at least one new event landed before the previous `max_seq`.
    pub prepended: bool,
}

/// Deduplicating, ascending-`seq` store of [`Envelope`] events.
#[derive(Debug, Default)]
pub struct OperationEventStore {
    events: Vec<Envelope>,
    seen: HashSet<u64>,
}

impl OperationEventStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn events(&self) -> &[Envelope] {
        &self.events
    }

    /// Highest stored sequence number, or `0` when empty.
    pub fn max_seq(&self) -> u64 {
        self.events.last().map_or(0, |e| e.seq)
    }

    /// Lowest stored sequence number, or `0` when empty.
    pub fn min_seq(&self) -> u64 {
        self.events.first().map_or(0, |e| e.seq)
    }

    pub fn clear(&mut self) {
        self.events.clear();
        self.seen.clear();
    }

    /// Insert a single event without allocating a temporary vector.
    pub fn insert_one(&mut self, ev: Envelope) -> InsertResult {
        if !self.seen.insert(ev.seq) {
            return InsertResult::default();
        }
        if self.events.last().is_none_or(|last| ev.seq > last.seq) {
            self.events.push(ev);
            return InsertResult {
                added: 1,
                prepended: false,
            };
        }
        let pos = self
            .events
            .partition_point(|existing| existing.seq < ev.seq);
        self.events.insert(pos, ev);
        InsertResult {
            added: 1,
            prepended: true,
        }
    }

    /// Insert a batch of events, deduplicating by `seq` and keeping ascending order.
    pub fn insert(&mut self, incoming: impl IntoIterator<Item = Envelope>) -> InsertResult {
        let iter = incoming.into_iter();
        let (lower, _) = iter.size_hint();
        let mut pending = Vec::with_capacity(lower);
        let mut sorted = true;
        let mut prev_pending_seq: Option<u64> = None;

        for ev in iter {
            if !self.seen.insert(ev.seq) {
                continue;
            }
            if let Some(prev) = prev_pending_seq {
                if ev.seq < prev {
                    sorted = false;
                }
            }
            prev_pending_seq = Some(ev.seq);
            pending.push(ev);
        }

        if pending.is_empty() {
            return InsertResult::default();
        }

        let added = pending.len();
        if !sorted {
            pending.sort_unstable_by_key(|ev| ev.seq);
        }

        let prev_max = self.events.last().map(|ev| ev.seq);
        let prepended = prev_max.is_some_and(|max| pending[0].seq < max);

        if prepended {
            let existing = std::mem::take(&mut self.events);
            self.events = merge_sorted(existing, pending);
        } else {
            self.events.extend(pending);
        }

        InsertResult { added, prepended }
    }
}

/// Merge two already-deduplicated, ascending-`seq` vectors without cloning envelopes.
fn merge_sorted(a: Vec<Envelope>, b: Vec<Envelope>) -> Vec<Envelope> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let mut ia = a.into_iter().peekable();
    let mut ib = b.into_iter().peekable();

    loop {
        match (ia.peek(), ib.peek()) {
            (Some(ea), Some(eb)) => {
                if ea.seq < eb.seq {
                    out.push(ia.next().expect("peeked Some"));
                } else {
                    out.push(ib.next().expect("peeked Some"));
                }
            }
            (Some(_), None) => {
                out.extend(ia);
                break;
            }
            (None, Some(_)) => {
                out.extend(ib);
                break;
            }
            (None, None) => break,
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurin_api::events::{Body, Level, Stream, Timestamp, ENVELOPE_VERSION};

    fn log_env(seq: u64, line: &str) -> Envelope {
        Envelope {
            v: ENVELOPE_VERSION,
            seq,
            ts: Timestamp::from_millis(1_700_000_000_000 + seq),
            op: "op-1".to_string(),
            body: Body::Log {
                level: Level::Info,
                node: Some("cp-1".to_string()),
                task: None,
                stream: Stream::Kurin,
                line: line.to_string(),
            },
        }
    }

    fn seqs(store: &OperationEventStore) -> Vec<u64> {
        store.events().iter().map(|e| e.seq).collect()
    }

    #[test]
    fn tail_append_and_bounds() {
        let mut store = OperationEventStore::new();
        assert!(store.is_empty());
        assert_eq!(store.min_seq(), 0);
        assert_eq!(store.max_seq(), 0);

        let r1 = store.insert([log_env(1, "a"), log_env(2, "b"), log_env(3, "c")]);
        assert_eq!(
            r1,
            InsertResult {
                added: 3,
                prepended: false
            }
        );
        assert_eq!(store.min_seq(), 1);
        assert_eq!(store.max_seq(), 3);

        let r2 = store.insert([log_env(4, "d"), log_env(5, "e")]);
        assert_eq!(
            r2,
            InsertResult {
                added: 2,
                prepended: false
            }
        );
        assert_eq!(seqs(&store), vec![1, 2, 3, 4, 5]);
        assert_eq!(
            store.insert_one(log_env(6, "f")),
            InsertResult {
                added: 1,
                prepended: false
            }
        );
        assert_eq!(seqs(&store), vec![1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn deduplicates_by_seq() {
        let mut store = OperationEventStore::new();
        assert_eq!(
            store.insert([log_env(1, "first"), log_env(1, "dup"), log_env(3, "three")]),
            InsertResult {
                added: 2,
                prepended: false
            }
        );
        assert_eq!(
            store.insert([log_env(1, "dup-again"), log_env(3, "dup-three")]),
            InsertResult {
                added: 0,
                prepended: false
            }
        );
        assert_eq!(
            store.insert_one(log_env(3, "dup-one")),
            InsertResult::default()
        );
        assert_eq!(seqs(&store), vec![1, 3]);
        match &store.events()[0].body {
            Body::Log { line, .. } => assert_eq!(line, "first"),
            other => panic!("unexpected body: {other:?}"),
        }
    }

    #[test]
    fn out_of_order_prepend_merges_and_flags() {
        let mut store = OperationEventStore::new();
        let _ = store.insert([log_env(10, "t10"), log_env(20, "t20")]);

        let r = store.insert([log_env(15, "t15"), log_env(5, "t5"), log_env(25, "t25")]);
        assert_eq!(
            r,
            InsertResult {
                added: 3,
                prepended: true
            }
        );
        assert_eq!(seqs(&store), vec![5, 10, 15, 20, 25]);
        assert_eq!(store.min_seq(), 5);
        assert_eq!(store.max_seq(), 25);

        let r_one = store.insert_one(log_env(1, "t1"));
        assert_eq!(
            r_one,
            InsertResult {
                added: 1,
                prepended: true
            }
        );
        assert_eq!(seqs(&store), vec![1, 5, 10, 15, 20, 25]);
    }

    #[test]
    fn unsorted_initial_batch_is_sorted_without_prepend() {
        let mut store = OperationEventStore::new();
        let r = store.insert([log_env(3, "c"), log_env(1, "a"), log_env(2, "b")]);
        assert_eq!(
            r,
            InsertResult {
                added: 3,
                prepended: false
            }
        );
        assert_eq!(seqs(&store), vec![1, 2, 3]);
    }
}
