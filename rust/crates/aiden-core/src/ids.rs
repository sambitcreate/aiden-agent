//! Id seam: production ids are random UUID v4 strings (`crypto.randomUUID()` in TS); tests use a
//! seeded, readable sequence.

use std::sync::atomic::{AtomicU64, Ordering};

/// A source of unique ids.
pub trait IdSource: Send + Sync {
    /// A new lowercase, hyphenated UUID v4 string.
    fn uuid(&self) -> String;
}

/// Random UUID v4 ids, as `crypto.randomUUID()`.
#[derive(Debug, Clone, Copy, Default)]
pub struct RandomIds;

impl IdSource for RandomIds {
    fn uuid(&self) -> String {
        uuid::Uuid::new_v4().hyphenated().to_string()
    }
}

/// Deterministic ids for tests: well-formed UUID v4 strings whose last group counts up from the
/// seed (`00000000-0000-4000-8000-000000000001`, ...).
#[derive(Debug, Default)]
pub struct SequentialIds {
    next: AtomicU64,
    prefix: u32,
}

impl SequentialIds {
    /// A sequence starting at `seed + 1`, with `prefix` as the first UUID group (so two sources
    /// in one test never collide).
    pub fn new(prefix: u32, seed: u64) -> Self {
        Self { next: AtomicU64::new(seed), prefix }
    }
}

impl IdSource for SequentialIds {
    fn uuid(&self) -> String {
        let n = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        format!("{:08x}-0000-4000-8000-{:012x}", self.prefix, n & 0xffff_ffff_ffff)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_ids_are_v4_and_unique() {
        let ids = RandomIds;
        let a = ids.uuid();
        assert_eq!(a.len(), 36);
        assert_eq!(&a[14..15], "4");
        assert_ne!(a, ids.uuid());
    }

    #[test]
    fn sequential_ids_count_up_from_the_seed() {
        let ids = SequentialIds::new(7, 0);
        assert_eq!(ids.uuid(), "00000007-0000-4000-8000-000000000001");
        assert_eq!(ids.uuid(), "00000007-0000-4000-8000-000000000002");
    }
}
