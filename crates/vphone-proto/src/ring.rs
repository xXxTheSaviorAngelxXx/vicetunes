//! Pure ring-index arithmetic (protocol.md section 3.3). No memory access.

use crate::layout::{RING_CAPACITY, RING_SLOTS};

/// Slot that index `i` lives in.
#[inline]
pub fn slot(i: u32) -> usize {
    (i as usize) & (RING_SLOTS - 1)
}

/// Events waiting between the two free-running counters (wrapping).
#[inline]
pub fn pending(write_idx: u32, read_idx: u32) -> u32 {
    write_idx.wrapping_sub(read_idx)
}

/// True if a writer must drop the next event.
#[inline]
pub fn is_full(write_idx: u32, read_idx: u32) -> bool {
    pending(write_idx, read_idx) >= RING_CAPACITY
}

/// True if there is nothing to read.
#[inline]
pub fn is_empty(write_idx: u32, read_idx: u32) -> bool {
    write_idx == read_idx
}

/// A pending count above the capacity cannot be produced by a correct writer.
#[inline]
pub fn is_corrupt(write_idx: u32, read_idx: u32) -> bool {
    pending(write_idx, read_idx) > RING_CAPACITY
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_wrap_at_64() {
        assert_eq!(slot(0), 0);
        assert_eq!(slot(63), 63);
        assert_eq!(slot(64), 0);
        assert_eq!(slot(u32::MAX), 63);
    }

    #[test]
    fn full_at_63_not_64() {
        assert!(!is_full(62, 0));
        assert!(is_full(63, 0));
        assert!(is_empty(5, 5));
        assert!(!is_empty(6, 5));
    }

    #[test]
    fn wrapping_counters() {
        let r = u32::MAX - 10;
        let w = r.wrapping_add(40);
        assert_eq!(pending(w, r), 40);
        assert!(!is_full(w, r));
        assert!(is_full(r.wrapping_add(63), r));
        assert!(is_corrupt(r.wrapping_add(64), r));
        assert!(!is_corrupt(r.wrapping_add(63), r));
        // reader ahead of writer by one reads as a huge pending count: corrupt
        assert!(is_corrupt(r, r.wrapping_add(1)));
    }
}
