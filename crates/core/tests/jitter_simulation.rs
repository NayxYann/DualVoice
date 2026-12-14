//! End-to-end simulation of the jitter buffer on an unreliable network.
//!
//! A sender emits one packet every 10 ms; the "network" delays each packet by a
//! random time (which also reorders them) and drops some. The receiver plays
//! one frame every 10 ms. Everything is deterministic: no real clock, no sockets.

use dualvoice_core::jitter::{CAPACITY, JitterBuffer, MAX_RESERVE, MIN_RESERVE, Playout, Stats};
use std::time::Duration;

struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn range(&mut self, low: u64, high: u64) -> u64 {
        low + self.next() % (high - low + 1)
    }
}

#[derive(Debug)]
struct Report {
    ticks: u64,
    played: u64,
    lost: u64,
    buffering: u64,
    final_reserve: usize,
    stats: Stats,
}

struct Network {
    min_delay_ms: u64,
    max_delay_ms: u64,
    loss_per_mille: u64,
}

fn simulate(network: &Network, seconds: u64, seed: u64) -> Report {
    let mut rng = XorShift(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let packets = seconds * 100;
    // (arrival time in ms, sequence number); the sequence starts near wrap-around.
    let first_seq = u32::MAX - 50;
    let mut in_flight: Vec<(u64, u32)> = Vec::new();
    for index in 0..packets {
        if rng.range(0, 999) < network.loss_per_mille {
            continue;
        }
        let sent = index * 10;
        let delay = rng.range(network.min_delay_ms, network.max_delay_ms);
        in_flight.push((sent + delay, first_seq.wrapping_add(index as u32)));
    }
    in_flight.sort_unstable();

    let mut buffer = JitterBuffer::new();
    let mut report = Report {
        ticks: 0,
        played: 0,
        lost: 0,
        buffering: 0,
        final_reserve: 0,
        stats: Stats::default(),
    };
    let mut next_packet = 0;
    for tick in 0..packets {
        let now_ms = tick * 10 + 5;
        let now = Duration::from_millis(now_ms);
        while let Some(&(arrival, seq)) = in_flight.get(next_packet) {
            if arrival > now_ms {
                break;
            }
            buffer.push(seq, seq, now);
            next_packet += 1;
        }
        assert!(buffer.len() <= CAPACITY);
        assert!((MIN_RESERVE..=MAX_RESERVE).contains(&buffer.reserve()));
        report.ticks += 1;
        match buffer.pop(now) {
            Playout::Frame { .. } => report.played += 1,
            Playout::Lost => report.lost += 1,
            Playout::Buffering => report.buffering += 1,
        }
    }
    report.final_reserve = buffer.reserve();
    report.stats = buffer.stats();
    report
}

fn percent(part: u64, whole: u64) -> f64 {
    part as f64 * 100.0 / whole as f64
}

#[test]
fn a_clean_lan_plays_everything_without_gaps() {
    let network = Network {
        min_delay_ms: 0,
        max_delay_ms: 4,
        loss_per_mille: 0,
    };
    let report = simulate(&network, 60, 1);
    println!("clean LAN: {report:?}");
    assert_eq!(report.stats.underruns, 0);
    assert_eq!(report.stats.concealed, 0);
    assert_eq!(report.stats.late, 0);
    // Only the initial fill is spent buffering.
    assert!(report.buffering <= MIN_RESERVE as u64 + 1, "{report:?}");
    assert_eq!(report.final_reserve, MIN_RESERVE);
}

#[test]
fn wifi_like_jitter_with_light_loss_stays_smooth() {
    let network = Network {
        min_delay_ms: 5,
        max_delay_ms: 35,
        loss_per_mille: 10,
    };
    for seed in 1..=5 {
        let report = simulate(&network, 120, seed);
        println!("wifi-like (seed {seed}): {report:?}");
        // Real losses are about 1 %; late packets can add a little.
        assert!(percent(report.lost, report.ticks) < 2.0, "{report:?}");
        assert!(percent(report.buffering, report.ticks) < 1.0, "{report:?}");
        assert!(report.stats.underruns <= 2, "{report:?}");
    }
}

#[test]
fn a_bad_network_degrades_but_keeps_playing_and_stays_bounded() {
    let network = Network {
        min_delay_ms: 5,
        max_delay_ms: 150,
        loss_per_mille: 50,
    };
    for seed in 1..=5 {
        let report = simulate(&network, 120, seed);
        println!("bad network (seed {seed}): {report:?}");
        assert!(percent(report.played, report.ticks) > 50.0, "{report:?}");
    }
}

#[test]
fn heavy_reordering_is_put_back_in_order() {
    // Delays up to 30 ms reorder many packets but lose none.
    let network = Network {
        min_delay_ms: 0,
        max_delay_ms: 30,
        loss_per_mille: 0,
    };
    let report = simulate(&network, 60, 7);
    println!("reordering: {report:?}");
    assert!(report.stats.reordered > 100, "{report:?}");
    assert_eq!(report.stats.duplicates, 0);
    assert!(
        percent(report.lost + report.buffering, report.ticks) < 2.0,
        "{report:?}"
    );
}
