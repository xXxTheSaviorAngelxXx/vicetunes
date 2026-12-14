//! Who owns an existing frame mapping (protocol.md section 7.2): when a starting app may take
//! over without `--force`. Pure logic; time and process liveness are passed in.

use crate::layout::FB_MAGIC;
use crate::region::HeaderSnapshot;

/// A v0 mapping whose `seq` has not moved for this long has no live writer (7.2).
pub const V0_STALE_AFTER_MS: u64 = 2000;

/// Watches `seq` of a v0 mapping. A v0 writer has no pid to check, so the only sign of life is a
/// counter that moves. Pocket-iOS publishes about 60 frames per second while it runs.
#[derive(Clone, Debug, Default)]
pub struct StaleWatch {
    last: Option<(u32, u64)>,
}

impl StaleWatch {
    pub fn new() -> StaleWatch {
        StaleWatch::default()
    }

    /// Feed one observation (`now_ms` any monotonic clock in milliseconds). Returns true once
    /// `seq` has stayed the same for at least [`V0_STALE_AFTER_MS`]. Any change restarts the clock.
    pub fn observe(&mut self, now_ms: u64, seq: u32) -> bool {
        match self.last {
            Some((s, since)) if s == seq => now_ms.saturating_sub(since) >= V0_STALE_AFTER_MS,
            _ => {
                self.last = Some((seq, now_ms));
                false
            }
        }
    }

    /// The `seq` of the most recent change (or first observation).
    pub fn last_change_seq(&self) -> Option<u32> {
        self.last.map(|(s, _)| s)
    }
}

/// Why an app may start over an existing mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TakeoverReason {
    /// A v1 header whose `writer_pid` is gone, or is this process (a restart).
    WriterGone,
    /// A v0 header whose `seq` did not advance for [`V0_STALE_AFTER_MS`].
    V0Stale,
}

/// Why an app must not start (without `--force`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InUseReason {
    /// A v1 header whose `writer_pid` is a live process.
    V1Live { pid: u32 },
    /// A v0 header whose `seq` is still advancing.
    V0Live,
}

/// Outcome of judging an existing frame mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerVerdict {
    /// No valid header: create the mapping fresh.
    Free,
    /// Valid header, no live writer: attach and continue `seq` (restart rules, 2.5).
    Takeover(TakeoverReason),
    /// Someone else is using the phone.
    InUse(InUseReason),
    /// A v0 header: decide by watching `seq` (see [`StaleWatch`]) and call [`judge`] again.
    NeedsV0Observation,
}

/// Judge an existing frame mapping.
///
/// * No magic: [`OwnerVerdict::Free`].
/// * `proto_version >= 1`: the writer is alive if `writer_pid` is a live process other than
///   `own_pid`.
/// * `proto_version == 0`: needs `v0_stale`, the result of watching `seq` for
///   [`V0_STALE_AFTER_MS`] (`None` = not watched yet).
pub fn judge(
    h: &HeaderSnapshot,
    own_pid: u32,
    writer_alive: bool,
    v0_stale: Option<bool>,
) -> OwnerVerdict {
    if h.magic != FB_MAGIC {
        return OwnerVerdict::Free;
    }
    if h.proto_version == 0 {
        return match v0_stale {
            None => OwnerVerdict::NeedsV0Observation,
            Some(true) => OwnerVerdict::Takeover(TakeoverReason::V0Stale),
            Some(false) => OwnerVerdict::InUse(InUseReason::V0Live),
        };
    }
    if h.writer_pid == own_pid || !writer_alive {
        OwnerVerdict::Takeover(TakeoverReason::WriterGone)
    } else {
        OwnerVerdict::InUse(InUseReason::V1Live { pid: h.writer_pid })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hdr(version: u32, pid: u32) -> HeaderSnapshot {
        HeaderSnapshot {
            magic: FB_MAGIC,
            proto_version: version,
            writer_pid: pid,
            seq: 5,
            seq_begin: 5,
            ..HeaderSnapshot::default()
        }
    }

    #[test]
    fn no_magic_is_free() {
        assert_eq!(
            judge(&HeaderSnapshot::default(), 1, true, None),
            OwnerVerdict::Free
        );
    }

    #[test]
    fn v1_judged_by_pid() {
        assert_eq!(
            judge(&hdr(1, 100), 1, true, None),
            OwnerVerdict::InUse(InUseReason::V1Live { pid: 100 })
        );
        assert_eq!(
            judge(&hdr(1, 100), 1, false, None),
            OwnerVerdict::Takeover(TakeoverReason::WriterGone)
        );
        // our own pid (a restart in the same process id space cannot be a live second writer)
        assert_eq!(
            judge(&hdr(1, 1), 1, true, None),
            OwnerVerdict::Takeover(TakeoverReason::WriterGone)
        );
    }

    #[test]
    fn v0_needs_observation_then_follows_it() {
        let h = hdr(0, 0);
        assert_eq!(judge(&h, 1, true, None), OwnerVerdict::NeedsV0Observation);
        assert_eq!(
            judge(&h, 1, true, Some(true)),
            OwnerVerdict::Takeover(TakeoverReason::V0Stale)
        );
        assert_eq!(
            judge(&h, 1, true, Some(false)),
            OwnerVerdict::InUse(InUseReason::V0Live)
        );
        // pid fields of a v0 header are not looked at
        let mut h = hdr(0, 4242);
        h.writer_pid = 4242;
        assert_eq!(judge(&h, 1, false, None), OwnerVerdict::NeedsV0Observation);
    }

    #[test]
    fn stale_watch_needs_two_seconds_without_change() {
        let mut w = StaleWatch::new();
        assert!(!w.observe(0, 7));
        assert!(!w.observe(500, 7));
        assert!(!w.observe(1999, 7));
        assert!(w.observe(2000, 7));
        assert!(w.observe(5000, 7));
    }

    #[test]
    fn stale_watch_restarts_when_seq_moves() {
        let mut w = StaleWatch::new();
        assert!(!w.observe(0, 7));
        assert!(!w.observe(1500, 8)); // moved: clock restarts at 1500
        assert!(!w.observe(3499, 8));
        assert!(w.observe(3500, 8));
        assert!(!w.observe(3600, 9)); // a live writer again
        assert_eq!(w.last_change_seq(), Some(9));
    }

    #[test]
    fn stale_watch_handles_seq_zero_and_wrap() {
        let mut w = StaleWatch::new();
        assert!(!w.observe(0, 0));
        assert!(
            w.observe(2000, 0),
            "a v0 header that never published is stale too"
        );
        let mut w = StaleWatch::new();
        assert!(!w.observe(0, u32::MAX));
        assert!(!w.observe(100, 1)); // wrapped, so it moved
    }
}
