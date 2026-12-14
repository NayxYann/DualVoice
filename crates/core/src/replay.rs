//! Sliding window that rejects replayed or too old packets.
//!
//! Same idea as in IPsec and WireGuard: remember the highest counter seen and a
//! bitmap of the 128 counters just below it. Call [`ReplayWindow::check`]
//! before decrypting and [`ReplayWindow::update`] only after the packet
//! authenticated, so forged packets cannot move the window.

/// How many counters below the highest one are still accepted.
pub const WINDOW: u64 = 128;

/// Tracks which counters of a session were already accepted.
#[derive(Debug, Clone, Default)]
pub struct ReplayWindow {
    highest: Option<u64>,
    /// Bit `i` is set when counter `highest - i` was seen.
    seen: u128,
}

impl ReplayWindow {
    /// Creates an empty window.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether `counter` could still be accepted (not seen and not too old).
    pub fn check(&self, counter: u64) -> bool {
        let Some(highest) = self.highest else {
            return true;
        };
        if counter > highest {
            return true;
        }
        let age = highest - counter;
        if age >= WINDOW {
            return false;
        }
        !self.bit(age)
    }

    /// Records an authenticated `counter`. Call [`Self::check`] first.
    pub fn update(&mut self, counter: u64) {
        let Some(highest) = self.highest else {
            self.highest = Some(counter);
            self.seen = 1;
            return;
        };
        if counter > highest {
            let shift = counter - highest;
            self.seen = u32::try_from(shift)
                .ok()
                .and_then(|shift| self.seen.checked_shl(shift))
                .unwrap_or(0)
                | 1;
            self.highest = Some(counter);
        } else {
            let age = highest - counter;
            if let Some(mask) = u32::try_from(age)
                .ok()
                .and_then(|age| 1u128.checked_shl(age))
            {
                self.seen |= mask;
            }
        }
    }

    fn bit(&self, age: u64) -> bool {
        u32::try_from(age)
            .ok()
            .and_then(|age| self.seen.checked_shr(age))
            .is_some_and(|shifted| shifted & 1 == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn accept(window: &mut ReplayWindow, counter: u64) -> bool {
        let ok = window.check(counter);
        if ok {
            window.update(counter);
        }
        ok
    }

    #[test]
    fn accepts_in_order_counters_once() {
        let mut window = ReplayWindow::new();
        for counter in 0..300 {
            assert!(accept(&mut window, counter));
            assert!(!accept(&mut window, counter), "replay of {counter}");
        }
    }

    #[test]
    fn accepts_reordered_packets_inside_the_window_once() {
        let mut window = ReplayWindow::new();
        assert!(accept(&mut window, 100));
        assert!(accept(&mut window, 95));
        assert!(accept(&mut window, 99));
        assert!(!accept(&mut window, 95));
        assert!(!accept(&mut window, 99));
        assert!(!accept(&mut window, 100));
        assert!(accept(&mut window, 101));
    }

    #[test]
    fn rejects_counters_older_than_the_window() {
        let mut window = ReplayWindow::new();
        assert!(accept(&mut window, 1_000));
        assert!(accept(&mut window, 1_000 - (WINDOW - 1)));
        assert!(!accept(&mut window, 1_000 - WINDOW));
        assert!(!accept(&mut window, 0));
    }

    #[test]
    fn a_big_jump_forgets_the_past_without_panicking() {
        let mut window = ReplayWindow::new();
        assert!(accept(&mut window, 5));
        assert!(accept(&mut window, u64::MAX - 1));
        assert!(!accept(&mut window, 5));
        assert!(accept(&mut window, u64::MAX));
        assert!(!accept(&mut window, u64::MAX));
    }

    #[test]
    fn check_alone_does_not_change_the_state() {
        let mut window = ReplayWindow::new();
        assert!(accept(&mut window, 10));
        assert!(window.check(11));
        assert!(window.check(11));
        assert!(accept(&mut window, 11));
    }

    struct XorShift(u64);

    impl XorShift {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    /// Compares the bitmap with a naive model on random counters.
    #[test]
    fn matches_a_naive_model() {
        for seed in 1..=40u64 {
            let mut rng = XorShift(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let mut window = ReplayWindow::new();
            let mut seen: HashSet<u64> = HashSet::new();
            let mut highest: Option<u64> = None;
            for _ in 0..4_000 {
                let base = highest.unwrap_or(1_000);
                let counter = match rng.next() % 4 {
                    0 => base.saturating_sub(rng.next() % 200),
                    1 => base + rng.next() % 5,
                    2 => base + rng.next() % 300,
                    _ => rng.next() % 2_000,
                };
                let expected = match highest {
                    None => true,
                    Some(h) => !seen.contains(&counter) && (counter > h || h - counter < WINDOW),
                };
                assert_eq!(
                    window.check(counter),
                    expected,
                    "counter {counter}, highest {highest:?}"
                );
                if expected {
                    window.update(counter);
                    seen.insert(counter);
                    highest = Some(highest.map_or(counter, |h| h.max(counter)));
                }
            }
        }
    }
}
