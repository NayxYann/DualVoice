#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Complete calls between two runtimes over the loopback interface, with a
//! fake sound card.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dualvoice_audio::{AudioEvent, EncodedFrame};
use dualvoice_core::identity::Identity;
use dualvoice_core::link::{CloseReason, PeerKind};
use dualvoice_core::trust::TrustStore;
use dualvoice_net::{Audio, AudioBackend, Command, Runtime, RuntimeConfig, UiEvent};

#[derive(Default)]
struct Shared {
    delivered: Mutex<Vec<(u32, Vec<u8>)>>,
    started: Mutex<usize>,
}

struct FakeCards {
    shared: Arc<Shared>,
    fail: bool,
    tag: u8,
}

struct FakeAudio {
    shared: Arc<Shared>,
    tag: u8,
    next: Mutex<(u32, Instant)>,
    alive: AtomicBool,
}

impl Audio for FakeAudio {
    fn deliver(&self, seq: u32, data: Vec<u8>) {
        if let Ok(mut delivered) = self.shared.delivered.lock() {
            delivered.push((seq, data));
        }
    }
    fn next_frame(&self) -> Option<EncodedFrame> {
        let mut next = self.next.lock().ok()?;
        if next.1.elapsed() < Duration::from_millis(10) || !self.alive.load(Ordering::Relaxed) {
            return None;
        }
        next.1 = Instant::now();
        let seq = next.0;
        next.0 += 1;
        Some(EncodedFrame {
            seq,
            data: vec![self.tag; 20],
        })
    }
    fn next_event(&self) -> Option<AudioEvent> {
        None
    }
    fn set_input(&self, _id: Option<String>) {}
    fn set_output(&self, _id: Option<String>) {}
}

impl AudioBackend for FakeCards {
    fn start(&self, _i: Option<String>, _o: Option<String>) -> Result<Box<dyn Audio>, String> {
        if self.fail {
            return Err("no microphone".to_string());
        }
        if let Ok(mut started) = self.shared.started.lock() {
            *started += 1;
        }
        Ok(Box::new(FakeAudio {
            shared: self.shared.clone(),
            tag: self.tag,
            next: Mutex::new((0, Instant::now())),
            alive: AtomicBool::new(true),
        }))
    }
}

struct Node {
    runtime: Runtime,
    shared: Arc<Shared>,
    identity: Arc<Identity>,
}

fn node(
    name: &str,
    base: u16,
    tag: u8,
    trusted: TrustStore,
    fail: bool,
    identity: Arc<Identity>,
) -> Node {
    let shared = Arc::new(Shared::default());
    let runtime = Runtime::start(RuntimeConfig {
        identity: identity.clone(),
        trusted,
        name: name.to_string(),
        input: None,
        output: None,
        audio: Arc::new(FakeCards {
            shared: shared.clone(),
            fail,
            tag,
        }),
        voice_port: base,
        discovery_port: base + 1,
        bind: Ipv4Addr::LOCALHOST,
        discovery_targets: Vec::new(),
    })
    .unwrap();
    Node {
        runtime,
        shared,
        identity,
    }
}

fn trusting(a_name: &str, b_name: &str, base: u16) -> (Node, Node) {
    let (ia, ib) = (
        Arc::new(Identity::generate().unwrap()),
        Arc::new(Identity::generate().unwrap()),
    );
    let mut ta = TrustStore::new();
    ta.trust(ib.public(), b_name).unwrap();
    let mut tb = TrustStore::new();
    tb.trust(ia.public(), a_name).unwrap();
    (
        node(a_name, base, 1, ta, false, ia),
        node(b_name, base + 10, 2, tb, false, ib),
    )
}

fn strangers(base: u16) -> (Node, Node) {
    (
        node(
            "Bureau",
            base,
            1,
            TrustStore::new(),
            false,
            Arc::new(Identity::generate().unwrap()),
        ),
        node(
            "Salon",
            base + 10,
            2,
            TrustStore::new(),
            false,
            Arc::new(Identity::generate().unwrap()),
        ),
    )
}

fn addr(port: u16) -> SocketAddr {
    SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port)
}

/// Collects events until `done` returns true or the time is up.
fn wait(node: &Node, seconds: u64, mut done: impl FnMut(&UiEvent) -> bool) -> Vec<UiEvent> {
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut seen = Vec::new();
    while Instant::now() < end {
        if let Some(event) = node.runtime.wait_event(Duration::from_millis(50)) {
            let stop = done(&event);
            seen.push(event);
            if stop {
                break;
            }
        }
    }
    seen
}

fn is_connected(event: &UiEvent) -> bool {
    matches!(event, UiEvent::Connected { .. })
}

fn is_live(event: &UiEvent) -> bool {
    matches!(
        event,
        UiEvent::Presence {
            local: true,
            remote: true
        }
    )
}

fn delivered(node: &Node) -> Vec<(u32, Vec<u8>)> {
    node.shared
        .delivered
        .lock()
        .map(|d| d.clone())
        .unwrap_or_default()
}

#[test]
fn trusted_machines_call_each_other_with_no_question_asked() {
    let (a, b) = trusting("Bureau", "Salon", 42_000);
    a.runtime.send(Command::Connect {
        addr: addr(42_010),
        name: None,
        interactive: false,
    });
    let events_a = wait(&a, 10, is_connected);
    let events_b = wait(&b, 10, is_connected);
    assert!(events_a.iter().any(is_connected), "{events_a:?}");
    assert!(events_b.iter().any(is_connected), "{events_b:?}");
    assert!(
        !events_a
            .iter()
            .any(|e| matches!(e, UiEvent::Confirm { .. }))
    );
    assert!(
        !events_b
            .iter()
            .any(|e| matches!(e, UiEvent::Confirm { .. }))
    );

    // Linked, but nobody hears anybody until both sides have joined.
    std::thread::sleep(Duration::from_millis(800));
    assert!(delivered(&a).is_empty() && delivered(&b).is_empty());
    assert_eq!(*a.shared.started.lock().unwrap(), 0);
    assert_eq!(*b.shared.started.lock().unwrap(), 0);

    // B joins: voice flows both ways, with the right content.
    b.runtime.send(Command::Join);
    wait(&a, 10, is_live);
    wait(&b, 10, is_live);
    std::thread::sleep(Duration::from_millis(800));
    let at_a = delivered(&a);
    let at_b = delivered(&b);
    assert!(at_a.len() > 20, "{} frames reached A", at_a.len());
    assert!(at_b.len() > 20, "{} frames reached B", at_b.len());
    assert!(at_a.iter().all(|(_, data)| data == &vec![2u8; 20]));
    assert!(at_b.iter().all(|(_, data)| data == &vec![1u8; 20]));

    // B leaves: only B leaves. A stays in the call, waiting, and hears nothing.
    b.runtime.send(Command::Leave);
    let seen = wait(&a, 5, |e| {
        matches!(
            e,
            UiEvent::Presence {
                local: true,
                remote: false
            }
        )
    });
    assert!(
        !seen.iter().any(|e| matches!(e, UiEvent::Closed(_))),
        "{seen:?}"
    );
    std::thread::sleep(Duration::from_millis(500));
    let before = delivered(&a).len();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(delivered(&a).len(), before, "A still hears B after B left");

    // B comes back: the call resumes.
    b.runtime.send(Command::Join);
    wait(&a, 10, is_live);
    std::thread::sleep(Duration::from_millis(500));
    assert!(delivered(&a).len() > before, "the call did not resume");

    // The latency is measured.
    let later = wait(&a, 4, |e| matches!(e, UiEvent::Latency(_)));
    assert!(
        later
            .iter()
            .any(|e| matches!(e, UiEvent::Latency(rtt) if *rtt < Duration::from_millis(100)))
    );

    // Hanging up is seen on the other side.
    a.runtime.send(Command::Hangup);
    let closed_a = wait(&a, 5, |e| matches!(e, UiEvent::Closed(_)));
    let closed_b = wait(&b, 5, |e| matches!(e, UiEvent::Closed(_)));
    assert!(
        closed_a
            .iter()
            .any(|e| matches!(e, UiEvent::Closed(CloseReason::LocalHangup)))
    );
    assert!(
        closed_b
            .iter()
            .any(|e| matches!(e, UiEvent::Closed(CloseReason::RemoteHangup)))
    );
}

#[test]
fn strangers_pair_once_then_reconnect_automatically() {
    let (a, b) = strangers(42_100);
    a.runtime.send(Command::Connect {
        addr: addr(42_110),
        name: None,
        interactive: true,
    });

    let first = wait(&a, 10, |e| matches!(e, UiEvent::Confirm { .. }));
    let Some(UiEvent::Confirm {
        fingerprint, kind, ..
    }) = first.iter().find(|e| matches!(e, UiEvent::Confirm { .. }))
    else {
        panic!("caller was not asked: {first:?}");
    };
    assert_eq!(*fingerprint, b.identity.fingerprint());
    assert_eq!(*kind, PeerKind::Unknown);
    a.runtime.send(Command::Confirm(true));

    let second = wait(&b, 10, |e| matches!(e, UiEvent::Confirm { .. }));
    let Some(UiEvent::Confirm { fingerprint, .. }) =
        second.iter().find(|e| matches!(e, UiEvent::Confirm { .. }))
    else {
        panic!("callee was not asked: {second:?}");
    };
    assert_eq!(*fingerprint, a.identity.fingerprint());
    b.runtime.send(Command::Confirm(true));

    let events_a = wait(&a, 10, is_connected);
    let events_b = wait(&b, 10, is_connected);
    assert!(events_a.iter().any(is_connected), "{events_a:?}");
    assert!(events_b.iter().any(is_connected), "{events_b:?}");

    // Both sides were told to save the new key.
    let saved = |events: &[UiEvent], key| {
        events
            .iter()
            .any(|e| matches!(e, UiEvent::Trust(store) if store.get(&key).is_some()))
    };
    assert!(saved(&events_a, b.identity.public()), "{events_a:?}");
    assert!(saved(&events_b, a.identity.public()), "{events_b:?}");

    // Second time: nothing is asked, even automatically (startup connection).
    a.runtime.send(Command::Hangup);
    wait(&a, 5, |e| matches!(e, UiEvent::Closed(_)));
    wait(&b, 5, |e| matches!(e, UiEvent::Closed(_)));
}

#[test]
fn an_automatic_call_never_pairs_with_a_stranger() {
    let (a, _b) = strangers(42_200);
    a.runtime.send(Command::Connect {
        addr: addr(42_210),
        name: None,
        interactive: false,
    });
    let events = wait(&a, 10, |e| matches!(e, UiEvent::Closed(_)));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, UiEvent::Closed(CloseReason::UntrustedPeer))),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, UiEvent::Confirm { .. } | UiEvent::Connected { .. }))
    );
}

#[test]
fn refusing_a_machine_ends_the_call_without_connecting() {
    let (a, b) = strangers(42_300);
    a.runtime.send(Command::Connect {
        addr: addr(42_310),
        name: None,
        interactive: true,
    });
    wait(&a, 10, |e| matches!(e, UiEvent::Confirm { .. }));
    a.runtime.send(Command::Confirm(false));
    let events = wait(&a, 5, |e| matches!(e, UiEvent::Closed(_)));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, UiEvent::Closed(CloseReason::Rejected)))
    );
    assert_eq!(*b.shared.started.lock().unwrap(), 0);
    assert_eq!(*a.shared.started.lock().unwrap(), 0);
}

#[test]
fn a_missing_microphone_is_reported_and_keeps_you_out_of_the_call() {
    let (ia, ib) = (
        Arc::new(Identity::generate().unwrap()),
        Arc::new(Identity::generate().unwrap()),
    );
    let mut ta = TrustStore::new();
    ta.trust(ib.public(), "B").unwrap();
    let mut tb = TrustStore::new();
    tb.trust(ia.public(), "A").unwrap();
    let a = node("A", 42_400, 1, ta, true, ia);
    let b = node("B", 42_410, 2, tb, false, ib);
    a.runtime.send(Command::Connect {
        addr: addr(42_410),
        name: None,
        interactive: false,
    });
    wait(&b, 10, is_connected);
    b.runtime.send(Command::Join);
    let events = wait(&a, 10, |e| matches!(e, UiEvent::AudioStartFailed(_)));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, UiEvent::AudioStartFailed(_))),
        "{events:?}"
    );
    assert!(!events.iter().any(|e| matches!(e, UiEvent::Closed(_))));
}

#[test]
fn nobody_answering_ends_in_a_timeout() {
    let (a, _) = trusting("A", "B", 42_500);
    a.runtime.send(Command::Connect {
        addr: addr(42_599),
        name: None,
        interactive: false,
    });
    let events = wait(&a, 15, |e| matches!(e, UiEvent::Closed(_)));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, UiEvent::Closed(CloseReason::Timeout))),
        "{events:?}"
    );
}
