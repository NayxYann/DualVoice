//! One call between two machines, as a state machine without any I/O.
//!
//! A [`Link`] lives for a single call attempt: it is created, runs the
//! handshake, carries the call and ends with [`Event::Closed`]. The runtime
//! owns the sockets and the clock: it passes every received datagram to
//! [`Link::receive`], calls [`Link::poll`] regularly, and sends what the link
//! returns. Because nothing here touches the network, every situation (loss,
//! duplicates, both machines calling each other, a user rejecting a pairing) is
//! covered by deterministic tests.
//!
//! ```text
//! Idle ── connect ──▶ Offering ──▶ (confirm?) ──▶ Established ──▶ Closed
//! Idle ── offer received ─▶ AwaitingProof ──▶ (confirm?) ──▶ Established ──▶ Closed
//! ```
//!
//! "confirm?" only happens for a machine that is not trusted yet: the link
//! emits [`Event::ConfirmPeer`] with the peer's fingerprint and waits for
//! [`Link::confirm`]. A trusted peer never asks anything, which is what lets
//! favorites reconnect at startup. A link created with `interactive: false`
//! refuses untrusted peers instead of asking.

use std::sync::Arc;
use std::time::Duration;

use crate::identity::{Fingerprint, Identity, PublicKey};
use crate::session::{Challenge, Initiator, Responder, Session, SessionError};
use crate::trust::{Trust, TrustStore};
use crate::wire::{self, Datagram, MAX_DATAGRAM, Message};

/// Delay before repeating a handshake datagram that got no answer.
const RETRY_INTERVAL: Duration = Duration::from_millis(500);
/// Give up on a handshake that has not completed after this long.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Give up when nobody confirms a new machine after this long.
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(120);
/// Interval between latency probes, which also keep the call alive.
const PING_INTERVAL: Duration = Duration::from_secs(1);
/// A call with no authenticated packet for this long is over.
const PEER_TIMEOUT: Duration = Duration::from_secs(5);
/// Minimum gap between two answers to handshake offers (cheap rate limit).
const OFFER_MIN_GAP: Duration = Duration::from_millis(100);
/// Round trips longer than this are ignored as implausible.
const MAX_PLAUSIBLE_RTT: Duration = Duration::from_secs(10);

/// How a link is set up.
#[derive(Debug, Clone)]
pub struct Config {
    /// This machine's identity.
    pub identity: Arc<Identity>,
    /// The machines the user has paired with.
    pub trusted: TrustStore,
    /// Whether a person can confirm a machine that is not trusted yet. False for
    /// automatic connections at startup.
    pub interactive: bool,
    /// Whether to answer handshake offers. Set it only in pairing mode or for an
    /// address the application expects: answering costs cryptographic work.
    pub accept_incoming: bool,
    /// Name the peer announced through discovery, used to notice a changed key.
    pub peer_name: Option<String>,
}

/// Why an untrusted machine needs confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerKind {
    /// Never paired.
    Unknown,
    /// A paired machine has this name, but with another key.
    KeyChanged {
        /// The name under which the previous key was trusted.
        known_name: String,
    },
}

/// Why a link ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseReason {
    /// The handshake or the confirmation took too long.
    Timeout,
    /// The call went silent.
    PeerTimeout,
    /// The other machine hung up or refused.
    RemoteHangup,
    /// This machine hung up.
    LocalHangup,
    /// The user refused the peer.
    Rejected,
    /// The peer is not trusted and nobody can confirm it.
    UntrustedPeer,
    /// The handshake failed authentication.
    HandshakeFailed,
}

/// Something the application should react to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Ask the user to compare `fingerprint` with the one shown on the other
    /// machine, then call [`Link::confirm`].
    ConfirmPeer {
        /// The peer's public key (store it if the user accepts).
        key: PublicKey,
        /// What both users compare.
        fingerprint: Fingerprint,
        /// Why a confirmation is needed.
        kind: PeerKind,
    },
    /// The call is established and the peer is authenticated.
    Connected {
        /// The peer's public key.
        remote: PublicKey,
        /// Whether the key was already trusted. When false, the user just
        /// confirmed it: the application should save it as trusted.
        trusted_before: bool,
    },
    /// An encoded audio frame from the peer.
    Audio {
        /// Frame sequence number, for the jitter buffer.
        seq: u32,
        /// Encoded audio.
        data: Vec<u8>,
    },
    /// The peer says whether it is taking part in the call.
    Presence(bool),
    /// Measured round-trip time.
    Latency(Duration),
    /// The link ended and can be dropped.
    Closed(CloseReason),
}

/// What a call into the link produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    /// A datagram to send to the peer.
    Send(Vec<u8>),
    /// Something to tell the application.
    Event(Event),
}

/// A coarse state for the user interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// Nothing started.
    Idle,
    /// Handshaking.
    Connecting,
    /// Waiting for [`Link::confirm`].
    AwaitingConfirmation,
    /// Call running.
    Connected,
    /// Over.
    Closed(CloseReason),
}

/// Sending audio failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkError {
    /// The call is not established yet, or is over.
    NotConnected,
    /// The datagram could not be built.
    Session(SessionError),
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotConnected => f.write_str("no call is established"),
            Self::Session(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for LinkError {}

#[derive(Debug)]
struct Offering {
    initiator: Initiator,
    session_id: u32,
    datagram: Vec<u8>,
    started: Duration,
    last_sent: Duration,
}

#[derive(Debug)]
struct ConfirmingResponder {
    challenge: Challenge,
    since: Duration,
}

#[derive(Debug)]
struct AwaitingProof {
    responder: Responder,
    session_id: u32,
    reply: Vec<u8>,
    since: Duration,
    last_sent: Duration,
}

#[derive(Debug)]
struct ConfirmingInitiator {
    session: Session,
    since: Duration,
}

#[derive(Debug)]
struct Established {
    session: Session,
    /// Last handshake datagram, repeated until the peer is heard from.
    tail: Option<Vec<u8>>,
    /// Whether an authenticated packet came from the peer.
    heard: bool,
    trusted_before: bool,
    since: Duration,
    last_rx: Duration,
    last_ping: Duration,
    last_tail: Duration,
}

#[derive(Debug)]
enum State {
    Idle,
    Offering(Offering),
    ConfirmingResponder(ConfirmingResponder),
    AwaitingProof(AwaitingProof),
    ConfirmingInitiator(ConfirmingInitiator),
    Established(Established),
    Closed(CloseReason),
}

enum Verdict {
    Trusted,
    Untrusted(PeerKind),
}

fn token(now: Duration) -> u64 {
    u64::try_from(now.as_millis()).unwrap_or(u64::MAX)
}

fn seal_message(session: &mut Session, message: &Message<'_>) -> Option<Vec<u8>> {
    let mut buffer = [0u8; MAX_DATAGRAM];
    let length = session.seal(message, &mut buffer).ok()?;
    buffer.get(..length).map(<[u8]>::to_vec)
}

/// A single call attempt between this machine and one peer.
#[derive(Debug)]
pub struct Link {
    config: Config,
    state: State,
    last_offer: Option<Duration>,
}

impl Link {
    /// Creates an idle link.
    pub fn new(config: Config) -> Self {
        Self {
            config,
            state: State::Idle,
            last_offer: None,
        }
    }

    /// Coarse state for the user interface.
    pub fn phase(&self) -> Phase {
        match &self.state {
            State::Idle => Phase::Idle,
            State::Offering(_) | State::AwaitingProof(_) => Phase::Connecting,
            State::ConfirmingResponder(_) | State::ConfirmingInitiator(_) => {
                Phase::AwaitingConfirmation
            }
            State::Established(established) if established.heard => Phase::Connected,
            State::Established(_) => Phase::Connecting,
            State::Closed(reason) => Phase::Closed(reason.clone()),
        }
    }

    /// Starts calling the peer. `session_id` should be random. Does nothing
    /// unless the link is idle.
    pub fn connect(&mut self, now: Duration, session_id: u32) -> Vec<Output> {
        if !matches!(self.state, State::Idle) {
            return Vec::new();
        }
        let mut buffer = [0u8; MAX_DATAGRAM];
        match Initiator::start(&self.config.identity, session_id, &mut buffer) {
            Ok((initiator, length)) => {
                let datagram = buffer.get(..length).unwrap_or_default().to_vec();
                self.state = State::Offering(Offering {
                    initiator,
                    session_id,
                    datagram: datagram.clone(),
                    started: now,
                    last_sent: now,
                });
                vec![Output::Send(datagram)]
            }
            Err(_) => self.close(CloseReason::HandshakeFailed),
        }
    }

    /// Processes a datagram received from the peer's address.
    pub fn receive(&mut self, now: Duration, datagram: &[u8]) -> Vec<Output> {
        match wire::parse(datagram) {
            Ok(Datagram::Handshake {
                session_id,
                step: 1,
                ..
            }) => self.on_offer(now, session_id, datagram),
            Ok(Datagram::Handshake {
                session_id,
                step: 2,
                ..
            }) => self.on_response(now, session_id, datagram),
            Ok(Datagram::Handshake {
                session_id,
                step: 3,
                ..
            }) => self.on_proof(now, session_id, datagram),
            Ok(Datagram::Transport { .. }) => self.on_transport(now, datagram),
            // Announcements belong to discovery; anything else is noise.
            _ => Vec::new(),
        }
    }

    /// Runs timers: retransmissions, probes and timeouts. Call it every few
    /// tens of milliseconds.
    pub fn poll(&mut self, now: Duration) -> Vec<Output> {
        let mut sends: Vec<Vec<u8>> = Vec::new();
        let mut close = None;
        match &mut self.state {
            State::Offering(offering) => {
                if now.saturating_sub(offering.started) >= HANDSHAKE_TIMEOUT {
                    close = Some(CloseReason::Timeout);
                } else if now.saturating_sub(offering.last_sent) >= RETRY_INTERVAL {
                    offering.last_sent = now;
                    sends.push(offering.datagram.clone());
                }
            }
            State::AwaitingProof(waiting) => {
                if now.saturating_sub(waiting.since) >= HANDSHAKE_TIMEOUT {
                    close = Some(CloseReason::Timeout);
                } else if now.saturating_sub(waiting.last_sent) >= RETRY_INTERVAL {
                    waiting.last_sent = now;
                    sends.push(waiting.reply.clone());
                }
            }
            State::ConfirmingResponder(confirming) => {
                if now.saturating_sub(confirming.since) >= CONFIRM_TIMEOUT {
                    close = Some(CloseReason::Timeout);
                }
            }
            State::ConfirmingInitiator(confirming) => {
                if now.saturating_sub(confirming.since) >= CONFIRM_TIMEOUT {
                    sends.extend(seal_message(&mut confirming.session, &Message::Bye));
                    close = Some(CloseReason::Timeout);
                }
            }
            State::Established(established) => {
                // A machine met for the first time may be waiting for its user to
                // compare fingerprints, which takes far longer than a handshake.
                let patience = if established.trusted_before {
                    HANDSHAKE_TIMEOUT
                } else {
                    CONFIRM_TIMEOUT
                };
                if !established.heard && now.saturating_sub(established.since) >= patience {
                    close = Some(CloseReason::Timeout);
                } else if established.heard
                    && now.saturating_sub(established.last_rx) >= PEER_TIMEOUT
                {
                    close = Some(CloseReason::PeerTimeout);
                } else {
                    if let Some(tail) = &established.tail
                        && now.saturating_sub(established.last_tail) >= RETRY_INTERVAL
                    {
                        established.last_tail = now;
                        sends.push(tail.clone());
                    }
                    if now.saturating_sub(established.last_ping) >= PING_INTERVAL {
                        established.last_ping = now;
                        sends.extend(seal_message(
                            &mut established.session,
                            &Message::Ping(token(now)),
                        ));
                    }
                }
            }
            State::Idle | State::Closed(_) => {}
        }
        let mut out: Vec<Output> = sends.into_iter().map(Output::Send).collect();
        if let Some(reason) = close {
            out.extend(self.close(reason));
        }
        out
    }

    /// Answers an [`Event::ConfirmPeer`]: `true` if the user compared the
    /// fingerprints and they match.
    pub fn confirm(&mut self, now: Duration, accept: bool) -> Vec<Output> {
        match std::mem::replace(&mut self.state, State::Idle) {
            State::ConfirmingResponder(confirming) => {
                if accept {
                    self.finish_initiator(now, confirming.challenge, false)
                } else {
                    self.close(CloseReason::Rejected)
                }
            }
            State::ConfirmingInitiator(mut confirming) => {
                if accept {
                    self.establish_responder(now, confirming.session, false)
                } else {
                    let mut out: Vec<Output> = seal_message(&mut confirming.session, &Message::Bye)
                        .into_iter()
                        .map(Output::Send)
                        .collect();
                    out.extend(self.close(CloseReason::Rejected));
                    out
                }
            }
            other => {
                self.state = other;
                Vec::new()
            }
        }
    }

    /// Hangs up. The peer is told when the call was established.
    pub fn hangup(&mut self, _now: Duration) -> Vec<Output> {
        let mut out = Vec::new();
        match &mut self.state {
            State::Closed(_) => return out,
            State::Established(established) => {
                // Twice, because a datagram can be lost.
                for _ in 0..2 {
                    out.extend(
                        seal_message(&mut established.session, &Message::Bye).map(Output::Send),
                    );
                }
            }
            State::ConfirmingInitiator(confirming) => {
                out.extend(seal_message(&mut confirming.session, &Message::Bye).map(Output::Send));
            }
            _ => {}
        }
        out.extend(self.close(CloseReason::LocalHangup));
        out
    }

    /// Encrypts an audio frame into `out` and returns the datagram length.
    pub fn send_audio(
        &mut self,
        seq: u32,
        data: &[u8],
        out: &mut [u8],
    ) -> Result<usize, LinkError> {
        match &mut self.state {
            State::Established(established) if established.heard => established
                .session
                .seal(&Message::Audio { seq, data }, out)
                .map_err(LinkError::Session),
            _ => Err(LinkError::NotConnected),
        }
    }

    /// Encrypts "I am (not) taking part in the call" into `out`.
    pub fn send_presence(&mut self, joined: bool, out: &mut [u8]) -> Result<usize, LinkError> {
        match &mut self.state {
            State::Established(established) => established
                .session
                .seal(&Message::Presence(joined), out)
                .map_err(LinkError::Session),
            _ => Err(LinkError::NotConnected),
        }
    }

    fn close(&mut self, reason: CloseReason) -> Vec<Output> {
        self.state = State::Closed(reason.clone());
        vec![Output::Event(Event::Closed(reason))]
    }

    fn verdict(&self, key: &PublicKey) -> Verdict {
        let name = self.config.peer_name.as_deref().unwrap_or("");
        match self.config.trusted.classify(key, name) {
            Trust::Trusted(_) => Verdict::Trusted,
            Trust::KeyChanged(known) => Verdict::Untrusted(PeerKind::KeyChanged {
                known_name: known.name.clone(),
            }),
            Trust::Unknown => Verdict::Untrusted(PeerKind::Unknown),
        }
    }

    fn confirm_event(key: PublicKey, kind: PeerKind) -> Output {
        Output::Event(Event::ConfirmPeer {
            key,
            fingerprint: key.fingerprint(),
            kind,
        })
    }

    /// Step 1 received: someone wants to call us.
    fn on_offer(&mut self, now: Duration, session_id: u32, datagram: &[u8]) -> Vec<Output> {
        enum Case {
            Idle,
            Offering(u32),
            Awaiting(u32),
            Other,
        }
        let case = match &self.state {
            State::Idle => Case::Idle,
            State::Offering(offering) => Case::Offering(offering.session_id),
            State::AwaitingProof(waiting) => Case::Awaiting(waiting.session_id),
            _ => Case::Other,
        };
        match case {
            Case::Idle => {
                if !self.config.accept_incoming {
                    return Vec::new();
                }
                if self
                    .last_offer
                    .is_some_and(|last| now.saturating_sub(last) < OFFER_MIN_GAP)
                {
                    return Vec::new();
                }
                self.last_offer = Some(now);
                self.answer_offer(now, session_id, datagram)
            }
            // Both machines called each other: the lowest session id wins, so
            // both sides settle on the same handshake without talking.
            Case::Offering(ours) if session_id < ours => {
                self.answer_offer(now, session_id, datagram)
            }
            Case::Awaiting(current) if current == session_id => {
                // Our answer was probably lost: repeat it, but not too often.
                if let State::AwaitingProof(waiting) = &mut self.state
                    && now.saturating_sub(waiting.last_sent) >= OFFER_MIN_GAP
                {
                    waiting.last_sent = now;
                    return vec![Output::Send(waiting.reply.clone())];
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn answer_offer(&mut self, now: Duration, session_id: u32, datagram: &[u8]) -> Vec<Output> {
        let mut buffer = [0u8; MAX_DATAGRAM];
        match Responder::receive_offer(&self.config.identity, datagram, &mut buffer) {
            Ok((responder, length)) => {
                let reply = buffer.get(..length).unwrap_or_default().to_vec();
                self.state = State::AwaitingProof(AwaitingProof {
                    responder,
                    session_id,
                    reply: reply.clone(),
                    since: now,
                    last_sent: now,
                });
                vec![Output::Send(reply)]
            }
            // A malformed offer is ignored: it must not disturb what we are doing.
            Err(_) => Vec::new(),
        }
    }

    /// Step 2 received: the peer answered our offer.
    fn on_response(&mut self, now: Duration, session_id: u32, datagram: &[u8]) -> Vec<Output> {
        match std::mem::replace(&mut self.state, State::Idle) {
            State::Offering(offering) if offering.session_id == session_id => {
                match offering.initiator.receive_response(datagram) {
                    Ok(challenge) => self.judge_responder(now, challenge),
                    Err(_) => self.close(CloseReason::HandshakeFailed),
                }
            }
            State::Established(mut established) => {
                // The peer repeated its answer: our last datagram was lost.
                let mut out = Vec::new();
                if established.session.session_id() == session_id
                    && let Some(tail) = &established.tail
                    && now.saturating_sub(established.last_tail) >= OFFER_MIN_GAP
                {
                    established.last_tail = now;
                    out.push(Output::Send(tail.clone()));
                }
                self.state = State::Established(established);
                out
            }
            other => {
                self.state = other;
                Vec::new()
            }
        }
    }

    /// The initiator learned the responder's key.
    fn judge_responder(&mut self, now: Duration, challenge: Challenge) -> Vec<Output> {
        let key = challenge.remote_public_key();
        match self.verdict(&key) {
            Verdict::Trusted => self.finish_initiator(now, challenge, true),
            Verdict::Untrusted(_) if !self.config.interactive => {
                self.close(CloseReason::UntrustedPeer)
            }
            Verdict::Untrusted(kind) => {
                self.state = State::ConfirmingResponder(ConfirmingResponder {
                    challenge,
                    since: now,
                });
                vec![Self::confirm_event(key, kind)]
            }
        }
    }

    fn finish_initiator(
        &mut self,
        now: Duration,
        challenge: Challenge,
        trusted_before: bool,
    ) -> Vec<Output> {
        let mut buffer = [0u8; MAX_DATAGRAM];
        match challenge.accept(&mut buffer) {
            Ok((mut session, length)) => {
                let tail = buffer.get(..length).unwrap_or_default().to_vec();
                let mut out = vec![Output::Send(tail.clone())];
                out.extend(
                    seal_message(&mut session, &Message::Ping(token(now))).map(Output::Send),
                );
                self.state = State::Established(Established {
                    session,
                    tail: Some(tail),
                    heard: false,
                    trusted_before,
                    since: now,
                    last_rx: now,
                    last_ping: now,
                    last_tail: now,
                });
                out
            }
            Err(_) => self.close(CloseReason::HandshakeFailed),
        }
    }

    /// Step 3 received: the initiator proved its key.
    fn on_proof(&mut self, now: Duration, session_id: u32, datagram: &[u8]) -> Vec<Output> {
        match std::mem::replace(&mut self.state, State::Idle) {
            State::AwaitingProof(waiting) if waiting.session_id == session_id => {
                match waiting.responder.receive_proof(datagram) {
                    Ok(session) => self.judge_initiator(now, session),
                    Err(_) => self.close(CloseReason::HandshakeFailed),
                }
            }
            other => {
                self.state = other;
                Vec::new()
            }
        }
    }

    /// The responder learned the initiator's key.
    fn judge_initiator(&mut self, now: Duration, mut session: Session) -> Vec<Output> {
        let key = session.remote_public_key();
        match self.verdict(&key) {
            Verdict::Trusted => self.establish_responder(now, session, true),
            Verdict::Untrusted(_) if !self.config.interactive => {
                let mut out: Vec<Output> = seal_message(&mut session, &Message::Bye)
                    .into_iter()
                    .map(Output::Send)
                    .collect();
                out.extend(self.close(CloseReason::UntrustedPeer));
                out
            }
            Verdict::Untrusted(kind) => {
                self.state = State::ConfirmingInitiator(ConfirmingInitiator {
                    session,
                    since: now,
                });
                vec![Self::confirm_event(key, kind)]
            }
        }
    }

    fn establish_responder(
        &mut self,
        now: Duration,
        mut session: Session,
        trusted_before: bool,
    ) -> Vec<Output> {
        // Nothing is reported or sent as audio until the initiator is heard
        // again: a call is only ever shared, never one-sided.
        let mut out: Vec<Output> = Vec::new();
        out.extend(seal_message(&mut session, &Message::Ping(token(now))).map(Output::Send));
        self.state = State::Established(Established {
            session,
            tail: None,
            heard: false,
            trusted_before,
            since: now,
            last_rx: now,
            last_ping: now,
            last_tail: now,
        });
        out
    }

    fn on_transport(&mut self, now: Duration, datagram: &[u8]) -> Vec<Output> {
        let State::Established(established) = &mut self.state else {
            return Vec::new();
        };
        let mut scratch = [0u8; MAX_DATAGRAM];
        let Ok(message) = established.session.open(datagram, &mut scratch) else {
            // Forged, replayed or corrupted: ignored, and it changed nothing.
            return Vec::new();
        };
        if matches!(message, Message::Bye) {
            return self.close(CloseReason::RemoteHangup);
        }
        established.last_rx = now;
        let mut out = Vec::new();
        if !established.heard {
            established.heard = true;
            established.tail = None;
            out.push(Output::Event(Event::Connected {
                remote: established.session.remote_public_key(),
                trusted_before: established.trusted_before,
            }));
        }
        match message {
            Message::Audio { seq, data } => {
                out.push(Output::Event(Event::Audio {
                    seq,
                    data: data.to_vec(),
                }));
            }
            Message::Ping(probe) => {
                out.extend(
                    seal_message(&mut established.session, &Message::Pong(probe)).map(Output::Send),
                );
            }
            Message::Pong(probe) => {
                let round_trip = Duration::from_millis(token(now).saturating_sub(probe));
                if round_trip <= MAX_PLAUSIBLE_RTT {
                    out.push(Output::Event(Event::Latency(round_trip)));
                }
            }
            Message::Presence(joined) => out.push(Output::Event(Event::Presence(joined))),
            Message::Bye => {}
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::Identity;

    struct XorShift(u64);

    impl XorShift {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    fn identity() -> Arc<Identity> {
        Arc::new(Identity::generate().unwrap())
    }

    fn config(
        me: &Arc<Identity>,
        trusted: &[(&Arc<Identity>, &str)],
        interactive: bool,
        accept_incoming: bool,
    ) -> Config {
        let mut store = TrustStore::new();
        for (identity, name) in trusted {
            store.trust(identity.public(), name).unwrap();
        }
        Config {
            identity: me.clone(),
            trusted: store,
            interactive,
            accept_incoming,
            peer_name: None,
        }
    }

    type Filter = Box<dyn FnMut(usize, &[u8]) -> bool>;

    /// Two links joined by a network that can lose and delay datagrams.
    struct Sim {
        now: Duration,
        links: [Link; 2],
        events: [Vec<Event>; 2],
        queue: Vec<(Duration, usize, Vec<u8>)>,
        delivered: Vec<(usize, Vec<u8>)>,
        latency: Duration,
        loss_per_mille: u64,
        rng: XorShift,
        filter: Option<Filter>,
    }

    impl Sim {
        fn new(a: Config, b: Config) -> Self {
            Self {
                now: Duration::from_secs(1),
                links: [Link::new(a), Link::new(b)],
                events: [Vec::new(), Vec::new()],
                queue: Vec::new(),
                delivered: Vec::new(),
                latency: Duration::from_millis(5),
                loss_per_mille: 0,
                rng: XorShift(0x1234_5678_9ABC_DEF1),
                filter: None,
            }
        }

        fn dispatch(&mut self, from: usize, outputs: Vec<Output>) {
            for output in outputs {
                match output {
                    Output::Event(event) => self.events[from].push(event),
                    Output::Send(data) => {
                        let to = 1 - from;
                        if self.loss_per_mille > 0 && self.rng.next() % 1000 < self.loss_per_mille {
                            continue;
                        }
                        if let Some(filter) = &mut self.filter
                            && filter(to, &data)
                        {
                            continue;
                        }
                        self.queue.push((self.now + self.latency, to, data));
                    }
                }
            }
        }

        fn step(&mut self) {
            self.now += Duration::from_millis(10);
            let now = self.now;
            let mut due = Vec::new();
            let mut later = Vec::new();
            for item in std::mem::take(&mut self.queue) {
                if item.0 <= now {
                    due.push(item)
                } else {
                    later.push(item)
                }
            }
            self.queue = later;
            for (_, to, data) in due {
                self.delivered.push((to, data.clone()));
                let out = self.links[to].receive(now, &data);
                self.dispatch(to, out);
            }
            for side in 0..2 {
                let out = self.links[side].poll(now);
                self.dispatch(side, out);
            }
        }

        fn run(&mut self, duration: Duration) {
            let end = self.now + duration;
            while self.now < end {
                self.step();
            }
        }

        fn seconds(&mut self, seconds: u64) {
            self.run(Duration::from_secs(seconds));
        }

        fn connect(&mut self, side: usize, session_id: u32) {
            let out = self.links[side].connect(self.now, session_id);
            self.dispatch(side, out);
        }

        fn confirm(&mut self, side: usize, accept: bool) {
            let out = self.links[side].confirm(self.now, accept);
            self.dispatch(side, out);
        }

        fn send_audio(&mut self, side: usize, seq: u32, data: &[u8]) {
            let mut buffer = [0u8; MAX_DATAGRAM];
            let length = self.links[side].send_audio(seq, data, &mut buffer).unwrap();
            self.queue
                .push((self.now + self.latency, 1 - side, buffer[..length].to_vec()));
        }

        fn connected(&self, side: usize) -> usize {
            self.events[side]
                .iter()
                .filter(|e| matches!(e, Event::Connected { .. }))
                .count()
        }

        fn closed(&self, side: usize) -> Option<CloseReason> {
            self.events[side].iter().find_map(|event| match event {
                Event::Closed(reason) => Some(reason.clone()),
                _ => None,
            })
        }

        fn confirmation(&self, side: usize) -> Option<(Fingerprint, PeerKind)> {
            self.events[side].iter().find_map(|event| match event {
                Event::ConfirmPeer {
                    fingerprint, kind, ..
                } => Some((*fingerprint, kind.clone())),
                _ => None,
            })
        }
    }

    /// Two machines that trust each other, both willing to take calls.
    fn trusting_pair() -> (Sim, Arc<Identity>, Arc<Identity>) {
        let (a, b) = (identity(), identity());
        let sim = Sim::new(
            config(&a, &[(&b, "B")], false, true),
            config(&b, &[(&a, "A")], false, true),
        );
        (sim, a, b)
    }

    /// Two machines that never met, with people in front of both.
    fn strangers() -> (Sim, Arc<Identity>, Arc<Identity>) {
        let (a, b) = (identity(), identity());
        let sim = Sim::new(config(&a, &[], true, true), config(&b, &[], true, true));
        (sim, a, b)
    }

    #[test]
    fn trusted_machines_connect_by_themselves_in_a_fraction_of_a_second() {
        let (mut sim, a, b) = trusting_pair();
        sim.connect(0, 0x1111);
        sim.seconds(1);
        for side in 0..2 {
            assert_eq!(
                sim.connected(side),
                1,
                "side {side}: {:?}",
                sim.events[side]
            );
            assert_eq!(sim.links[side].phase(), Phase::Connected);
            assert!(sim.confirmation(side).is_none());
            assert!(sim.closed(side).is_none());
        }
        assert!(sim.events[0].contains(&Event::Connected {
            remote: b.public(),
            trusted_before: true
        }));
        assert!(sim.events[1].contains(&Event::Connected {
            remote: a.public(),
            trusted_before: true
        }));
    }

    #[test]
    fn audio_flows_and_latency_is_measured() {
        let (mut sim, _, _) = trusting_pair();
        sim.connect(0, 1);
        sim.seconds(1);
        let frame = [7u8; 40];
        sim.send_audio(0, 11, &frame);
        sim.send_audio(1, 22, &frame);
        sim.seconds(3);
        assert!(sim.events[1].contains(&Event::Audio {
            seq: 11,
            data: frame.to_vec()
        }));
        assert!(sim.events[0].contains(&Event::Audio {
            seq: 22,
            data: frame.to_vec()
        }));
        let latency = sim.events[0].iter().find_map(|event| match event {
            Event::Latency(rtt) => Some(*rtt),
            _ => None,
        });
        let latency = latency.expect("no latency measured");
        assert!(latency >= Duration::from_millis(10) && latency <= Duration::from_millis(60));
    }

    #[test]
    fn audio_cannot_be_sent_before_the_call_is_established() {
        let (mut sim, _, _) = trusting_pair();
        let mut buffer = [0u8; MAX_DATAGRAM];
        assert_eq!(
            sim.links[0].send_audio(1, &[1], &mut buffer),
            Err(LinkError::NotConnected)
        );
        sim.connect(0, 1);
        assert_eq!(
            sim.links[0].send_audio(1, &[1], &mut buffer),
            Err(LinkError::NotConnected)
        );
    }

    #[test]
    fn strangers_pair_once_with_both_users_comparing_fingerprints() {
        let (mut sim, a, b) = strangers();
        sim.connect(0, 0x2222);
        sim.seconds(1);

        // The caller is asked first, and nothing is connected yet.
        let (fingerprint, kind) = sim.confirmation(0).expect("caller not asked");
        assert_eq!(fingerprint, b.fingerprint());
        assert_eq!(kind, PeerKind::Unknown);
        assert!(
            sim.confirmation(1).is_none(),
            "the callee must not be asked before the caller"
        );
        assert_eq!(sim.links[0].phase(), Phase::AwaitingConfirmation);

        sim.confirm(0, true);
        sim.seconds(1);
        let (fingerprint, _) = sim.confirmation(1).expect("callee not asked");
        assert_eq!(fingerprint, a.fingerprint());
        assert_eq!(sim.connected(0) + sim.connected(1), 0);

        sim.confirm(1, true);
        sim.seconds(1);
        for side in 0..2 {
            assert_eq!(sim.connected(side), 1);
            assert!(sim.events[side].iter().any(|e| matches!(
                e,
                Event::Connected {
                    trusted_before: false,
                    ..
                }
            )));
        }
    }

    #[test]
    fn a_slow_user_on_the_other_side_does_not_break_the_pairing() {
        for delay in [11u64, 30, 100] {
            let (mut sim, _, _) = strangers();
            sim.connect(0, 77);
            sim.seconds(1);
            sim.confirm(0, true);
            sim.seconds(delay);
            assert!(sim.closed(0).is_none(), "caller gave up after {delay} s");
            sim.confirm(1, true);
            sim.seconds(2);
            for side in 0..2 {
                assert_eq!(sim.connected(side), 1, "delay {delay}, side {side}");
                assert!(sim.closed(side).is_none(), "delay {delay}, side {side}");
            }
            sim.seconds(8);
            assert!(sim.closed(0).is_none() && sim.closed(1).is_none());
        }
    }

    #[test]
    fn the_caller_can_refuse_and_the_callee_gives_up_quietly() {
        let (mut sim, _, _) = strangers();
        sim.connect(0, 3);
        sim.seconds(1);
        sim.confirm(0, false);
        assert_eq!(sim.closed(0), Some(CloseReason::Rejected));
        sim.seconds(12);
        assert!(sim.confirmation(1).is_none());
        assert_eq!(sim.closed(1), Some(CloseReason::Timeout));
    }

    #[test]
    fn the_callee_can_refuse_and_the_caller_is_told_without_connecting() {
        let (mut sim, _, _) = strangers();
        sim.connect(0, 4);
        sim.seconds(1);
        sim.confirm(0, true);
        sim.seconds(1);
        sim.confirm(1, false);
        sim.seconds(1);
        assert_eq!(sim.closed(1), Some(CloseReason::Rejected));
        assert_eq!(sim.closed(0), Some(CloseReason::RemoteHangup));
        assert_eq!(
            sim.connected(0) + sim.connected(1),
            0,
            "a refusal must never look connected"
        );
    }

    #[test]
    fn an_automatic_connection_never_trusts_a_stranger() {
        let (a, b) = (identity(), identity());
        // The caller has nobody to ask (startup), the callee is a stranger.
        let mut sim = Sim::new(config(&a, &[], false, false), config(&b, &[], true, true));
        sim.connect(0, 5);
        sim.seconds(1);
        assert_eq!(sim.closed(0), Some(CloseReason::UntrustedPeer));
        assert!(sim.confirmation(0).is_none());
        sim.seconds(11);
        assert_eq!(sim.closed(1), Some(CloseReason::Timeout));
        assert_eq!(sim.connected(0) + sim.connected(1), 0);
    }

    #[test]
    fn an_automatic_callee_refuses_a_stranger_and_tells_the_caller() {
        let (a, b) = (identity(), identity());
        let mut sim = Sim::new(config(&a, &[], true, false), config(&b, &[], false, true));
        sim.connect(0, 6);
        sim.seconds(1);
        sim.confirm(0, true);
        sim.seconds(1);
        assert_eq!(sim.closed(1), Some(CloseReason::UntrustedPeer));
        assert_eq!(sim.closed(0), Some(CloseReason::RemoteHangup));
    }

    #[test]
    fn a_changed_key_under_a_trusted_name_is_flagged_and_never_automatic() {
        let (a, real_b, impostor) = (identity(), identity(), identity());
        let mut caller = config(&a, &[(&real_b, "Bureau")], true, false);
        caller.peer_name = Some("Bureau".to_string());
        let mut sim = Sim::new(caller, config(&impostor, &[], true, true));
        sim.connect(0, 7);
        sim.seconds(1);
        let (_, kind) = sim.confirmation(0).expect("no warning");
        assert_eq!(
            kind,
            PeerKind::KeyChanged {
                known_name: "Bureau".to_string()
            }
        );
        assert_eq!(sim.connected(0), 0);

        // Without anybody to confirm, the same situation just fails.
        let mut caller = config(&a, &[(&real_b, "Bureau")], false, false);
        caller.peer_name = Some("Bureau".to_string());
        let mut sim = Sim::new(caller, config(&impostor, &[], true, true));
        sim.connect(0, 8);
        sim.seconds(1);
        assert_eq!(sim.closed(0), Some(CloseReason::UntrustedPeer));
    }

    #[test]
    fn a_lossy_network_still_connects() {
        for seed in 1..=20u64 {
            let (mut sim, _, _) = trusting_pair();
            sim.rng = XorShift(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            sim.loss_per_mille = 300;
            sim.connect(0, seed as u32);
            sim.seconds(9);
            assert_eq!(sim.connected(0), 1, "seed {seed}");
            assert_eq!(sim.connected(1), 1, "seed {seed}");
        }
    }

    #[test]
    fn a_dead_network_ends_in_a_timeout_after_ten_seconds() {
        let (mut sim, _, _) = trusting_pair();
        sim.loss_per_mille = 1000;
        sim.connect(0, 9);
        sim.seconds(9);
        assert_eq!(sim.closed(0), None);
        sim.seconds(2);
        assert_eq!(sim.closed(0), Some(CloseReason::Timeout));
    }

    #[test]
    fn a_lost_last_handshake_datagram_is_repaired() {
        let (mut sim, _, _) = trusting_pair();
        let mut dropped = false;
        sim.filter = Some(Box::new(move |_, data| {
            let is_step_3 = matches!(wire::parse(data), Ok(Datagram::Handshake { step: 3, .. }));
            if is_step_3 && !dropped {
                dropped = true;
                return true;
            }
            false
        }));
        sim.connect(0, 10);
        sim.seconds(4);
        assert_eq!(sim.connected(0), 1);
        assert_eq!(sim.connected(1), 1);
    }

    #[test]
    fn a_lost_answer_is_repaired() {
        let (mut sim, _, _) = trusting_pair();
        let mut dropped = false;
        sim.filter = Some(Box::new(move |_, data| {
            let is_step_2 = matches!(wire::parse(data), Ok(Datagram::Handshake { step: 2, .. }));
            if is_step_2 && !dropped {
                dropped = true;
                return true;
            }
            false
        }));
        sim.connect(0, 11);
        sim.seconds(4);
        assert_eq!(sim.connected(0), 1);
        assert_eq!(sim.connected(1), 1);
    }

    #[test]
    fn two_machines_calling_each_other_end_up_in_one_call() {
        for (first, second) in [(100u32, 200u32), (200, 100), (1, u32::MAX), (u32::MAX, 1)] {
            let (mut sim, _, _) = trusting_pair();
            sim.connect(0, first);
            sim.connect(1, second);
            sim.seconds(3);
            for side in 0..2 {
                assert_eq!(
                    sim.connected(side),
                    1,
                    "{first}/{second} side {side}: {:?}",
                    sim.events[side]
                );
                assert!(sim.closed(side).is_none(), "{first}/{second}");
            }
            // The call really works in both directions.
            sim.send_audio(0, 1, &[1, 2, 3]);
            sim.send_audio(1, 2, &[4, 5, 6]);
            sim.seconds(1);
            assert!(sim.events[1].contains(&Event::Audio {
                seq: 1,
                data: vec![1, 2, 3]
            }));
            assert!(sim.events[0].contains(&Event::Audio {
                seq: 2,
                data: vec![4, 5, 6]
            }));
        }
    }

    #[test]
    fn a_machine_that_does_not_take_calls_stays_silent() {
        let (a, b) = (identity(), identity());
        let mut sim = Sim::new(
            config(&a, &[(&b, "B")], false, true),
            config(&b, &[(&a, "A")], false, false),
        );
        sim.connect(0, 12);
        sim.seconds(12);
        assert!(sim.events[1].is_empty());
        assert!(
            sim.delivered.iter().all(|(to, _)| *to == 1),
            "it must never answer"
        );
        assert_eq!(sim.closed(0), Some(CloseReason::Timeout));
    }

    #[test]
    fn offers_are_answered_at_most_once_in_a_burst() {
        let (a, b) = (identity(), identity());
        let mut callee = Link::new(config(&b, &[(&a, "A")], false, true));
        let mut answers = 0;
        for session_id in 0..50 {
            let mut buffer = [0u8; MAX_DATAGRAM];
            let (_, length) = Initiator::start(&a, session_id, &mut buffer).unwrap();
            let out = callee.receive(Duration::from_secs(1), &buffer[..length]);
            answers += out.iter().filter(|o| matches!(o, Output::Send(_))).count();
        }
        assert_eq!(answers, 1);
    }

    #[test]
    fn hanging_up_tells_the_other_side() {
        let (mut sim, _, _) = trusting_pair();
        sim.connect(0, 13);
        sim.seconds(1);
        let out = sim.links[0].hangup(sim.now);
        sim.dispatch(0, out);
        sim.seconds(1);
        assert_eq!(sim.closed(0), Some(CloseReason::LocalHangup));
        assert_eq!(sim.closed(1), Some(CloseReason::RemoteHangup));
        assert_eq!(
            sim.links[1].phase(),
            Phase::Closed(CloseReason::RemoteHangup)
        );
        // A closed link ignores everything.
        assert!(sim.links[0].hangup(sim.now).is_empty());
        assert!(sim.links[1].poll(sim.now).is_empty());
    }

    #[test]
    fn a_silent_peer_is_detected_after_five_seconds() {
        let (mut sim, _, _) = trusting_pair();
        sim.connect(0, 14);
        sim.seconds(2);
        sim.loss_per_mille = 1000;
        sim.seconds(4);
        assert!(sim.closed(0).is_none());
        sim.seconds(3);
        assert_eq!(sim.closed(0), Some(CloseReason::PeerTimeout));
        assert_eq!(sim.closed(1), Some(CloseReason::PeerTimeout));
    }

    #[test]
    fn a_short_outage_does_not_end_the_call() {
        let (mut sim, _, _) = trusting_pair();
        sim.connect(0, 15);
        sim.seconds(2);
        sim.loss_per_mille = 1000;
        sim.seconds(3);
        sim.loss_per_mille = 0;
        sim.seconds(5);
        assert!(sim.closed(0).is_none() && sim.closed(1).is_none());
        assert_eq!(sim.links[0].phase(), Phase::Connected);
    }

    #[test]
    fn a_replayed_audio_datagram_is_delivered_only_once() {
        let (mut sim, _, _) = trusting_pair();
        sim.connect(0, 16);
        sim.seconds(1);
        let mut buffer = [0u8; MAX_DATAGRAM];
        let length = sim.links[0].send_audio(5, &[9, 9, 9], &mut buffer).unwrap();
        let datagram = buffer[..length].to_vec();
        let mut audio = 0;
        for _ in 0..5 {
            let out = sim.links[1].receive(sim.now, &datagram);
            audio += out
                .iter()
                .filter(|o| matches!(o, Output::Event(Event::Audio { .. })))
                .count();
        }
        assert_eq!(audio, 1);
    }

    #[test]
    fn forged_traffic_cannot_disturb_a_call_or_a_handshake() {
        let (mut sim, _, _) = trusting_pair();
        let mut rng = XorShift(0xFEED_FACE_0BAD_F00D);
        sim.connect(0, 0xAB12_CD34);
        for round in 0..1_000 {
            for side in 0..2 {
                let length = (rng.next() % 120) as usize;
                let mut bytes: Vec<u8> = (0..length).map(|_| rng.next() as u8).collect();
                if round % 2 == 0 && bytes.len() >= 8 {
                    bytes[0] = wire::MAGIC;
                    bytes[1] = wire::VERSION;
                    bytes[2] = 1 + (rng.next() % 2) as u8;
                    bytes[7] = 1 + (rng.next() % 3) as u8;
                }
                let out = sim.links[side].receive(sim.now, &bytes);
                assert!(
                    out.iter().all(|o| matches!(o, Output::Send(_))),
                    "garbage produced an event: {out:?}"
                );
            }
            sim.step();
        }
        assert_eq!(sim.connected(0), 1);
        assert_eq!(sim.connected(1), 1);
        assert!(sim.closed(0).is_none() && sim.closed(1).is_none());
    }

    #[test]
    fn no_state_panics_on_random_input() {
        let (a, b) = (identity(), identity());
        let mut rng = XorShift(0x0123_4567_89AB_CDEF);
        for seed in 0..40u64 {
            // Stop the scripted run at a different point each time, so the
            // random datagrams hit every state of the link.
            let mut sim = Sim::new(config(&a, &[], true, true), config(&b, &[], true, true));
            sim.connect(0, seed as u32);
            for _ in 0..seed {
                sim.step();
            }
            if seed % 5 == 0 {
                sim.confirm(0, true);
            }
            for _ in 0..200 {
                let length = (rng.next() % 200) as usize;
                let bytes: Vec<u8> = (0..length).map(|_| rng.next() as u8).collect();
                for side in 0..2 {
                    let _ = sim.links[side].receive(sim.now, &bytes);
                    let _ = sim.links[side].poll(sim.now);
                }
            }
            let _ = sim.links[0].confirm(sim.now, false);
            let _ = sim.links[1].hangup(sim.now);
        }
    }
}
