//! What all loaded boards may hold in memory together. The per-board caps
//! alone would let enough boards, each under its own cap, exhaust the
//! process; this budget is shared by every board and fails closed.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// The default for everything loaded at once, in bytes of weight.
pub const MAX_LOADED: usize = 144 * 1024 * 1024;
/// The default for boards loaded at once.
pub const MAX_ROOMS: usize = 2000;
/// A loaded board's fixed cost: its maps, layers and broadcast queue.
pub const ROOM_COST: usize = 64 * 1024;
/// Each byte of stroke JSON is held about this many times: the stroke
/// itself, the snapshot cache built from it, a sheet preview and allocator
/// slack. Measured with the ignored `memory_harness` test.
pub const COPIES: usize = 4;

/// The weight of a board holding `bytes` of stroke JSON.
pub fn weight(bytes: usize) -> usize {
    ROOM_COST + COPIES * bytes
}

/// One address's joins may hold at most this share of the budget at a time with their
/// copies of a board (council P3-B), beyond the first join, which may always try.
pub const ADDR_SHARE: usize = 8;

/// What one address's joins hold of the memory budget while their snapshots are sent,
/// shared by the address's connections (council P3-B).
#[derive(Clone, Default)]
pub struct Held(Arc<AtomicUsize>);

impl Held {
    /// Hold `n` more bytes, if the address holds nothing yet or stays within `cap`.
    pub fn take(&self, n: usize, cap: usize) -> bool {
        self.0
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |h| {
                (h == 0 || h + n <= cap).then_some(h + n)
            })
            .is_ok()
    }

    /// Let go of `n` bytes taken with [`Held::take`].
    pub fn give(&self, n: usize) {
        let _ = self
            .0
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |h| {
                Some(h.saturating_sub(n))
            });
    }

    pub fn bytes(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

/// What a connection's catch-up queue holds of the budget while it waits for its snapshot
/// to be sent (W5). Everything still held is given back on drop.
pub struct Queued {
    mem: Arc<Memory>,
    bytes: usize,
}

impl Queued {
    pub fn new(mem: Arc<Memory>) -> Queued {
        Queued { mem, bytes: 0 }
    }

    /// Charge `n` more bytes; false (and nothing charged) if the budget has no room.
    pub fn add(&mut self, n: usize) -> bool {
        if !self.mem.grow(n) {
            return false;
        }
        self.bytes += n;
        true
    }

    /// Give back `n` bytes charged with [`Queued::add`].
    pub fn sub(&mut self, n: usize) {
        let n = n.min(self.bytes);
        self.bytes -= n;
        self.mem.shrink(n);
    }
}

impl Drop for Queued {
    fn drop(&mut self) {
        self.mem.shrink(self.bytes);
    }
}

#[derive(Default)]
struct Used {
    bytes: usize,
    rooms: usize,
}

pub struct Memory {
    used: Mutex<Used>,
    max_bytes: usize,
    max_rooms: usize,
}

impl Memory {
    pub fn new(max_bytes: usize, max_rooms: usize) -> Memory {
        Memory {
            used: Mutex::new(Used::default()),
            max_bytes,
            max_rooms,
        }
    }

    /// Take a board of `weight` in, or say no if it does not fit.
    pub fn admit(&self, weight: usize) -> bool {
        let mut u = self.used.lock().unwrap();
        if u.rooms >= self.max_rooms || u.bytes + weight > self.max_bytes {
            return false;
        }
        u.rooms += 1;
        u.bytes += weight;
        true
    }

    /// Whether a board of `weight` would be admitted now.
    pub fn fits(&self, weight: usize) -> bool {
        let u = self.used.lock().unwrap();
        u.rooms < self.max_rooms && u.bytes + weight <= self.max_bytes
    }

    /// A loaded board grows by `n`, if it fits.
    pub fn grow(&self, n: usize) -> bool {
        let mut u = self.used.lock().unwrap();
        if u.bytes + n > self.max_bytes {
            return false;
        }
        u.bytes += n;
        true
    }

    /// A loaded board shrank by `n`.
    pub fn shrink(&self, n: usize) {
        let mut u = self.used.lock().unwrap();
        u.bytes = u.bytes.saturating_sub(n);
    }

    /// A board of `weight` was let go.
    pub fn release(&self, weight: usize) {
        let mut u = self.used.lock().unwrap();
        u.rooms = u.rooms.saturating_sub(1);
        u.bytes = u.bytes.saturating_sub(weight);
    }

    /// What one address's joins may hold of this budget ([`ADDR_SHARE`]).
    pub fn addr_cap(&self) -> usize {
        self.max_bytes / ADDR_SHARE
    }

    /// Bytes and boards held, for tests.
    pub fn used(&self) -> (usize, usize) {
        let u = self.used.lock().unwrap();
        (u.bytes, u.rooms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_budget_holds_and_gives_back() {
        let m = Memory::new(weight(100), 2);
        assert!(m.admit(weight(60)));
        assert!(!m.admit(weight(60)), "two would not fit");
        assert!(!m.grow(COPIES * 41));
        assert!(m.grow(COPIES * 40));
        m.shrink(COPIES * 40);
        m.release(weight(60));
        assert_eq!(m.used(), (0, 0));
        let m = Memory::new(usize::MAX / 2, 1);
        assert!(m.admit(1));
        assert!(!m.admit(1), "the board count is capped too");
    }

    /// W5: a catch-up queue is charged to the budget, refused when it does not fit, and
    /// everything it still holds goes back when it ends.
    #[test]
    fn a_catch_up_queue_is_charged_and_given_back() {
        let m = Arc::new(Memory::new(1000, 10));
        let mut q = Queued::new(m.clone());
        assert!(q.add(600));
        assert_eq!(m.used().0, 600);
        let mut other = Queued::new(m.clone());
        assert!(
            !other.add(401),
            "the budget is shared, so 401 more does not fit"
        );
        assert_eq!(m.used().0, 600, "a refused add charges nothing");
        q.sub(200);
        assert_eq!(m.used().0, 400);
        assert!(other.add(600));
        drop(q);
        assert_eq!(m.used().0, 600);
        drop(other);
        assert_eq!(m.used().0, 0);
    }
}
