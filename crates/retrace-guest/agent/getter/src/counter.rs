use std::sync::atomic::{AtomicU64, Ordering};

/// Count one. The write is an atomic read-modify-write, not a plain store.
pub fn bump(c: &AtomicU64) {
    c.fetch_add(1, Ordering::Relaxed);
}
