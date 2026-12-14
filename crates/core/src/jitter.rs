//! Adaptive jitter buffer.
//!
//! Ported from the 1.x playback logic (`audio.rs`) with three differences:
//!
//! * it is generic over the packet payload, so it can hold Opus packets and let
//!   the decoder conceal losses instead of repeating a faded copy of PCM;
//! * time is passed in by the caller, so behaviour is deterministic in tests;
//! * it never panics: all arithmetic on sequence numbers wraps.
//!
//! Packets are stored in a fixed window of [`CAPACITY`] slots indexed by
//! sequence number. [`JitterBuffer::pop`] is meant to be called once per
//! 10 ms frame by the playback side and never allocates.

use std::time::Duration;

/// Number of sequence numbers the buffer can reorder across.
pub const CAPACITY: usize = 64;
/// Smallest playout reserve, in frames (4 frames = 40 ms).
pub const MIN_RESERVE: usize = 4;
/// Largest playout reserve, in frames (18 frames = 180 ms).
pub const MAX_RESERVE: usize = 18;

/// No packet for this long means the stream restarted.
const SILENCE_RESET: Duration = Duration::from_millis(500);
/// Stable playback for this long lets the reserve shrink by one frame.
const STABLE_BEFORE_SHRINK: Duration = Duration::from_secs(10);
/// Consecutive missing frames reported as [`Playout::Lost`] before rebuffering.
const MAX_CONCEALED: usize = 2;
/// Frames held above the reserve before stale audio is trimmed.
const BACKLOG_SLACK: usize = 8;

/// Counters describing what happened to the stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    /// Packets handed to [`JitterBuffer::push`].
    pub received: u64,
    /// Packets that arrived after their slot was already played or skipped.
    pub late: u64,
    /// Packets received twice.
    pub duplicates: u64,
    /// Packets that arrived out of order but in time.
    pub reordered: u64,
    /// Frames reported as lost for the decoder to conceal.
    pub concealed: u64,
    /// Times playback ran dry and had to buffer again.
    pub underruns: u64,
    /// Packets dropped to cut latency or to resynchronize.
    pub trimmed: u64,
    /// Times the stream was resynchronized from scratch.
    pub resets: u64,
}

/// What the playback side should do for the next 10 ms frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Playout<T> {
    /// Play this packet. `discontinuity` is true when audio before it was
    /// concealed, skipped or restarted, so the decoder may want to smooth it.
    Frame {
        /// The packet payload.
        item: T,
        /// Whether the previous frame was not this packet's predecessor.
        discontinuity: bool,
    },
    /// The packet is missing: ask the decoder to conceal one frame.
    Lost,
    /// Not enough audio buffered yet: play silence.
    Buffering,
}

#[derive(Debug)]
struct Slot<T> {
    seq: u32,
    item: T,
}

/// Signed distance from `from` to `to` in wrapping sequence space.
/// Positive when `to` is ahead of `from`.
fn distance(from: u32, to: u32) -> i32 {
    to.wrapping_sub(from) as i32
}

fn index(seq: u32) -> usize {
    seq as usize % CAPACITY
}

/// Reorders packets, absorbs jitter and decides when audio is lost.
#[derive(Debug)]
pub struct JitterBuffer<T> {
    slots: [Option<Slot<T>>; CAPACITY],
    expected: Option<u32>,
    highest: Option<u32>,
    held: usize,
    ready: bool,
    played: bool,
    reserve: usize,
    missing: usize,
    discontinuity: bool,
    last_arrival: Option<Duration>,
    stable_since: Duration,
    stats: Stats,
}

impl<T> Default for JitterBuffer<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> JitterBuffer<T> {
    /// Creates an empty buffer with the smallest reserve.
    pub fn new() -> Self {
        Self {
            slots: std::array::from_fn(|_| None),
            expected: None,
            highest: None,
            held: 0,
            ready: false,
            played: false,
            reserve: MIN_RESERVE,
            missing: 0,
            discontinuity: true,
            last_arrival: None,
            stable_since: Duration::ZERO,
            stats: Stats::default(),
        }
    }

    /// Number of packets currently waiting to be played.
    pub fn len(&self) -> usize {
        self.held
    }

    /// Whether no packet is waiting.
    pub fn is_empty(&self) -> bool {
        self.held == 0
    }

    /// Current playout reserve in frames.
    pub fn reserve(&self) -> usize {
        self.reserve
    }

    /// Current playout reserve in milliseconds (one frame is 10 ms).
    pub fn reserve_ms(&self) -> u64 {
        self.reserve as u64 * 10
    }

    /// Counters since creation.
    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// Offers a packet received from the network at monotonic time `now`.
    pub fn push(&mut self, seq: u32, item: T, now: Duration) {
        self.stats.received += 1;

        if let Some(expected) = self.expected {
            let silent = self
                .last_arrival
                .is_some_and(|last| now.saturating_sub(last) >= SILENCE_RESET);
            // A sender that restarts begins again near zero, far behind us.
            let restarted = distance(seq, expected) > CAPACITY as i32 && seq < 256;
            if silent || restarted {
                self.reset(seq, now);
            }
        }
        self.last_arrival = Some(now);

        let expected = *self.expected.get_or_insert(seq);
        let ahead = distance(expected, seq);
        if ahead < 0 {
            if !self.played && ahead.unsigned_abs() < CAPACITY as u32 {
                // Playback has not started: an earlier packet just arrived late.
                self.expected = Some(seq);
            } else {
                self.stats.late += 1;
                return;
            }
        } else if ahead as usize >= CAPACITY {
            // A jump this large cannot be repaired within a real-time deadline.
            self.stats.trimmed += self.held as u64;
            self.reset(seq, now);
            self.reserve = (self.reserve + 2).min(MAX_RESERVE);
        }

        match self.highest {
            Some(highest) if distance(highest, seq) < 0 => self.stats.reordered += 1,
            _ => self.highest = Some(seq),
        }

        let Some(slot) = self.slots.get_mut(index(seq)) else {
            return;
        };
        match slot {
            Some(existing) if existing.seq == seq => self.stats.duplicates += 1,
            Some(existing) => {
                // Defensive: a stale packet occupied the slot.
                *existing = Slot { seq, item };
                self.stats.trimmed += 1;
            }
            None => {
                *slot = Some(Slot { seq, item });
                self.held += 1;
            }
        }
    }

    /// Returns what to play for the next 10 ms frame, at monotonic time `now`.
    pub fn pop(&mut self, now: Duration) -> Playout<T> {
        if !self.ready {
            if self.held < self.reserve {
                return Playout::Buffering;
            }
            self.ready = true;
            self.missing = 0;
            self.stable_since = now;
            // Resume at the oldest packet actually held. After a long gap the
            // old position is far behind: concealing the whole gap would only
            // play silence and trigger a second rebuffer.
            if let Some(next) = self.nearest_held() {
                self.trim_before(next);
            }
        }

        if now.saturating_sub(self.stable_since) >= STABLE_BEFORE_SHRINK
            && self.reserve > MIN_RESERVE
        {
            self.reserve -= 1;
            self.stable_since = now;
            if self.held > self.reserve + 1
                && let Some(expected) = self.expected
            {
                // Skip one frame to bring the latency down with the reserve.
                self.trim_before(expected.wrapping_add(1));
            }
        }

        if self.held > self.reserve + BACKLOG_SLACK
            && let Some(highest) = self.highest
        {
            // Stale audio after a load spike: keep only the newest reserve.
            let keep = self.reserve.saturating_sub(1) as u32;
            self.trim_before(highest.wrapping_sub(keep));
        }

        if !self.played {
            // Nothing played since the last (re)start: begin at the oldest packet
            // we actually have instead of treating a missing first one as a loss.
            if let Some(next) = self.nearest_held() {
                self.trim_before(next);
            }
        }

        let Some(expected) = self.expected else {
            return Playout::Buffering;
        };
        if let Some(slot) = self.slots.get_mut(index(expected))
            && slot.as_ref().is_some_and(|found| found.seq == expected)
            && let Some(found) = slot.take()
        {
            self.held = self.held.saturating_sub(1);
            self.played = true;
            self.missing = 0;
            self.expected = Some(expected.wrapping_add(1));
            let discontinuity = std::mem::take(&mut self.discontinuity);
            return Playout::Frame {
                item: found.item,
                discontinuity,
            };
        }

        if self.played && self.missing < MAX_CONCEALED {
            // A short gap: let the decoder conceal it, never repeat audio forever.
            self.missing += 1;
            self.stats.concealed += 1;
            self.discontinuity = true;
            self.expected = Some(expected.wrapping_add(1));
            return Playout::Lost;
        }

        // Too much is missing: jump to whatever arrived next and buffer again.
        if let Some(next) = self.nearest_held() {
            self.trim_before(next);
        }
        self.rebuffer(now);
        Playout::Buffering
    }

    /// Sequence number of the held packet closest after `expected`.
    fn nearest_held(&self) -> Option<u32> {
        let expected = self.expected?;
        self.slots
            .iter()
            .flatten()
            .map(|slot| slot.seq)
            .min_by_key(|seq| seq.wrapping_sub(expected))
    }

    fn reset(&mut self, seq: u32, now: Duration) {
        for slot in &mut self.slots {
            *slot = None;
        }
        self.expected = Some(seq);
        self.highest = None;
        self.held = 0;
        self.ready = false;
        self.played = false;
        self.missing = 0;
        self.discontinuity = true;
        self.stable_since = now;
        self.stats.resets += 1;
    }

    /// Drops every held packet older than `seq` and continues from `seq`.
    fn trim_before(&mut self, seq: u32) {
        for slot in &mut self.slots {
            if slot
                .as_ref()
                .is_some_and(|held| distance(seq, held.seq) < 0)
            {
                *slot = None;
                self.held = self.held.saturating_sub(1);
                self.stats.trimmed += 1;
            }
        }
        self.expected = Some(seq);
        self.discontinuity = true;
    }

    fn rebuffer(&mut self, now: Duration) {
        self.ready = false;
        self.discontinuity = true;
        self.reserve = (self.reserve + 2).min(MAX_RESERVE);
        self.stable_since = now;
        self.stats.underruns += 1;
    }

    #[cfg(test)]
    fn occupied_slots(&self) -> usize {
        self.slots.iter().flatten().count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: Duration = Duration::ZERO;

    fn at(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn frame(buffer: &mut JitterBuffer<u32>, now: Duration) -> Option<(u32, bool)> {
        match buffer.pop(now) {
            Playout::Frame {
                item,
                discontinuity,
            } => Some((item, discontinuity)),
            _ => None,
        }
    }

    #[test]
    fn buffers_until_the_reserve_is_filled() {
        let mut buffer = JitterBuffer::new();
        for seq in 0..3 {
            buffer.push(seq, seq, T0);
            assert_eq!(buffer.pop(T0), Playout::Buffering);
        }
        buffer.push(3, 3, T0);
        assert_eq!(frame(&mut buffer, T0), Some((0, true)));
        assert_eq!(frame(&mut buffer, T0), Some((1, false)));
    }

    #[test]
    fn plays_in_order_and_reorders_within_the_window() {
        let mut buffer = JitterBuffer::new();
        for seq in [0, 2, 1, 4, 3, 5, 6] {
            buffer.push(seq, seq, T0);
        }
        let played: Vec<u32> = (0..7)
            .filter_map(|_| frame(&mut buffer, T0))
            .map(|f| f.0)
            .collect();
        assert_eq!(played, [0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(buffer.stats().reordered, 2);
        assert_eq!(buffer.occupied_slots(), buffer.len());
    }

    #[test]
    fn a_single_lost_packet_is_reported_then_playback_continues() {
        let mut buffer = JitterBuffer::new();
        for seq in (0..10).filter(|seq| *seq != 5) {
            buffer.push(seq, seq, T0);
        }
        let mut out = Vec::new();
        for _ in 0..9 {
            out.push(buffer.pop(T0));
        }
        assert!(matches!(out[4], Playout::Frame { item: 4, .. }));
        assert_eq!(out[5], Playout::Lost);
        assert_eq!(
            out[6],
            Playout::Frame {
                item: 6,
                discontinuity: true
            }
        );
        assert_eq!(buffer.stats().concealed, 1);
        assert_eq!(buffer.stats().underruns, 0);
    }

    #[test]
    fn a_long_gap_rebuffers_with_a_larger_reserve_then_recovers() {
        let mut buffer = JitterBuffer::new();
        for seq in 0..4 {
            buffer.push(seq, seq, T0);
        }
        for _ in 0..4 {
            assert!(frame(&mut buffer, T0).is_some());
        }
        assert_eq!(buffer.pop(T0), Playout::Lost);
        assert_eq!(buffer.pop(T0), Playout::Lost);
        assert_eq!(buffer.pop(T0), Playout::Buffering);
        assert_eq!(buffer.stats().underruns, 1);
        assert_eq!(buffer.reserve(), MIN_RESERVE + 2);

        // The stream resumes later: nothing plays until the new reserve is full.
        for seq in 20..25 {
            buffer.push(seq, seq, T0);
            assert_eq!(buffer.pop(T0), Playout::Buffering);
        }
        buffer.push(25, 25, T0);
        assert_eq!(frame(&mut buffer, T0), Some((20, true)));
    }

    #[test]
    fn duplicates_and_late_packets_are_ignored() {
        let mut buffer = JitterBuffer::new();
        for seq in 0..8 {
            buffer.push(seq, seq, T0);
        }
        buffer.push(3, 3, T0);
        assert_eq!(buffer.stats().duplicates, 1);
        assert_eq!(buffer.len(), 8);

        for _ in 0..3 {
            assert!(frame(&mut buffer, T0).is_some());
        }
        buffer.push(1, 1, T0);
        assert_eq!(buffer.stats().late, 1);
        assert_eq!(buffer.occupied_slots(), buffer.len());
    }

    #[test]
    fn sequence_numbers_wrap_around() {
        let mut buffer = JitterBuffer::new();
        let start = u32::MAX - 3;
        for offset in 0..8u32 {
            let seq = start.wrapping_add(offset);
            buffer.push(seq, seq, T0);
        }
        let played: Vec<u32> = (0..8)
            .filter_map(|_| frame(&mut buffer, T0))
            .map(|f| f.0)
            .collect();
        let expected: Vec<u32> = (0..8u32).map(|offset| start.wrapping_add(offset)).collect();
        assert_eq!(played, expected);
        assert_eq!(buffer.stats().late, 0);
    }

    #[test]
    fn the_stream_resynchronizes_after_silence() {
        let mut buffer = JitterBuffer::new();
        for seq in 100..110 {
            buffer.push(seq, seq, at(u64::from(seq - 100) * 10));
        }
        assert!(frame(&mut buffer, at(100)).is_some());

        // One second of silence, then the sender starts at another number.
        for seq in 5000..5006 {
            buffer.push(seq, seq, at(1_100));
        }
        assert_eq!(buffer.stats().resets, 1);
        assert_eq!(frame(&mut buffer, at(1_100)), Some((5000, true)));
    }

    #[test]
    fn a_restarted_sender_is_detected_without_silence() {
        let mut buffer = JitterBuffer::new();
        for seq in 1000..1010 {
            buffer.push(seq, seq, T0);
        }
        for _ in 0..5 {
            assert!(frame(&mut buffer, T0).is_some());
        }
        for seq in 0..6 {
            buffer.push(seq, seq, at(20));
        }
        assert_eq!(buffer.stats().resets, 1);
        assert_eq!(frame(&mut buffer, at(20)), Some((0, true)));
    }

    #[test]
    fn a_huge_jump_resets_and_raises_the_reserve() {
        let mut buffer = JitterBuffer::new();
        for seq in 0..6 {
            buffer.push(seq, seq, T0);
        }
        assert!(frame(&mut buffer, T0).is_some());
        buffer.push(10_000, 10_000, at(10));
        assert_eq!(buffer.stats().resets, 1);
        assert_eq!(buffer.reserve(), MIN_RESERVE + 2);
        assert_eq!(buffer.len(), 1);
        assert_eq!(buffer.occupied_slots(), buffer.len());
    }

    #[test]
    fn a_backlog_after_a_load_spike_is_trimmed_to_the_newest_audio() {
        let mut buffer = JitterBuffer::new();
        for seq in 0..30 {
            buffer.push(seq, seq, T0);
        }
        // The newest `reserve` packets are kept, the stale ones are dropped.
        assert_eq!(frame(&mut buffer, T0), Some((26, true)));
        assert!(buffer.len() <= MIN_RESERVE);
        assert!(buffer.stats().trimmed >= 20);
    }

    #[test]
    fn a_lost_first_packet_does_not_count_as_an_underrun() {
        let mut buffer = JitterBuffer::new();
        buffer.push(0, 0, T0);
        for seq in 2..8 {
            buffer.push(seq, seq, T0);
        }
        // Packet 1 never arrives, but packet 0 was played: this is a real loss.
        assert_eq!(frame(&mut buffer, T0), Some((0, true)));
        assert_eq!(buffer.pop(T0), Playout::Lost);
        assert_eq!(buffer.stats().underruns, 0);

        // At startup, when the first expected packet is missing, begin at the next.
        let mut fresh = JitterBuffer::new();
        fresh.push(5, 5, T0);
        fresh.push(2, 2, T0);
        fresh.push(3, 3, T0);
        fresh.push(4, 4, T0);
        assert!(frame(&mut fresh, T0).is_some());
        assert_eq!(fresh.stats().underruns, 0);
    }

    #[test]
    fn the_reserve_shrinks_back_after_stable_playback() {
        let mut buffer = JitterBuffer::new();
        // Force one underrun: reserve grows to MIN_RESERVE + 2.
        for seq in 0..4 {
            buffer.push(seq, seq, T0);
        }
        while frame(&mut buffer, T0).is_some() {}
        assert_eq!(buffer.pop(T0), Playout::Lost);
        assert_eq!(buffer.pop(T0), Playout::Buffering);
        assert_eq!(buffer.reserve(), MIN_RESERVE + 2);

        // A perfect stream for 60 seconds, one packet per 10 ms. The jump when the
        // stream resumes raises the reserve to 8; it shrinks by one frame per 10 s.
        let mut next = 100u32;
        let mut now = at(100);
        let mut lowest = buffer.reserve();
        for _ in 0..6_000 {
            buffer.push(next, next, now);
            next = next.wrapping_add(1);
            let _ = buffer.pop(now);
            lowest = lowest.min(buffer.reserve());
            now += Duration::from_millis(10);
        }
        assert_eq!(lowest, MIN_RESERVE);
        assert_eq!(buffer.occupied_slots(), buffer.len());
    }

    /// Small deterministic generator so the fuzz test needs no dependency.
    struct XorShift(u64);

    impl XorShift {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    #[test]
    fn random_input_never_panics_and_keeps_its_invariants() {
        for seed in 1..=50u64 {
            let mut rng = XorShift(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let mut buffer = JitterBuffer::new();
            let mut now = Duration::ZERO;
            let mut sequence = rng.next() as u32;
            for _ in 0..5_000 {
                now += Duration::from_millis(rng.next() % 40);
                match rng.next() % 10 {
                    0 => sequence = rng.next() as u32,
                    1 => sequence = sequence.wrapping_sub((rng.next() % 200) as u32),
                    _ => sequence = sequence.wrapping_add((rng.next() % 4) as u32),
                }
                if !rng.next().is_multiple_of(3) {
                    buffer.push(sequence, sequence, now);
                }
                if rng.next().is_multiple_of(2) {
                    let _ = buffer.pop(now);
                }
                assert_eq!(buffer.occupied_slots(), buffer.len());
                assert!(buffer.len() <= CAPACITY);
                assert!((MIN_RESERVE..=MAX_RESERVE).contains(&buffer.reserve()));
            }
        }
    }
}
