//! Encrypted sessions between two machines.
//!
//! A session starts with a three-message Noise `XX` handshake sent as UDP
//! datagrams, then every packet is encrypted and authenticated with
//! ChaCha20-Poly1305. `XX` gives both sides the other's static public key, so
//! whether to trust it is the application's decision (see [`crate::trust`]):
//!
//! ```text
//! initiator                                   responder
//! Initiator::start            ── step 1 ──▶   Responder::receive_offer
//! Initiator::receive_response ◀── step 2 ──   (knows nothing about the initiator yet)
//! Challenge::remote_public_key  → trust it?
//! Challenge::accept           ── step 3 ──▶   Responder::receive_proof
//!                                             Session::remote_public_key → trust it?
//! ```
//!
//! The initiator can still abort after step 2 without ever revealing its own
//! key. Neither side must treat the peer as authenticated before checking the
//! key it learned.
//!
//! Each direction has its own key and a packet counter that doubles as the
//! nonce. The datagram header is authenticated as additional data, and a
//! sliding [`ReplayWindow`] rejects replays and packets that are too old.
//! Packets that fail authentication change nothing, so forged traffic cannot
//! disturb a running call.

use std::fmt;

use snow::{Builder, HandshakeState, StatelessTransportState};

use crate::identity::{Identity, KEY_LEN, NOISE_PATTERN, PublicKey};
use crate::replay::ReplayWindow;
use crate::wire::{self, Datagram, MAX_DATAGRAM, Message, TRANSPORT_HEADER_LEN, WireError};

/// Binds the handshake to this protocol and version.
const PROLOGUE: &[u8] = b"DualVoice v2";
const STEP_OFFER: u8 = 1;
const STEP_RESPONSE: u8 = 2;
const STEP_PROOF: u8 = 3;
/// Large enough for any Noise `XX` message.
const NOISE_BUFFER: usize = 256;

/// Why a handshake or an encrypted packet was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionError {
    /// The datagram is malformed.
    Wire(WireError),
    /// The datagram is not the one expected at this point.
    UnexpectedDatagram,
    /// The datagram belongs to another session.
    WrongSession,
    /// The handshake message failed authentication or is invalid.
    Handshake,
    /// The packet failed authentication.
    Decrypt,
    /// The packet could not be encrypted (output buffer too small).
    Encrypt,
    /// The packet was already received, or is too old.
    Replay,
    /// The counter space of this session is exhausted: start a new session.
    Exhausted,
    /// The cryptographic backend could not be set up.
    Internal,
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wire(error) => write!(f, "malformed datagram: {error}"),
            Self::UnexpectedDatagram => f.write_str("unexpected datagram"),
            Self::WrongSession => f.write_str("datagram of another session"),
            Self::Handshake => f.write_str("handshake failed"),
            Self::Decrypt => f.write_str("packet failed authentication"),
            Self::Encrypt => f.write_str("packet could not be encrypted"),
            Self::Replay => f.write_str("replayed or too old packet"),
            Self::Exhausted => f.write_str("session counter exhausted"),
            Self::Internal => f.write_str("cryptographic backend error"),
        }
    }
}

impl std::error::Error for SessionError {}

impl From<WireError> for SessionError {
    fn from(error: WireError) -> Self {
        Self::Wire(error)
    }
}

fn handshake_state(
    identity: &Identity,
    session_id: u32,
    initiator: bool,
) -> Result<HandshakeState, SessionError> {
    let params = NOISE_PATTERN.parse().map_err(|_| SessionError::Internal)?;
    let mut prologue = PROLOGUE.to_vec();
    prologue.extend_from_slice(&session_id.to_be_bytes());
    let builder = Builder::new(params)
        .local_private_key(identity.private_bytes())
        .and_then(|builder| builder.prologue(&prologue))
        .map_err(|_| SessionError::Internal)?;
    let state = if initiator {
        builder.build_initiator()
    } else {
        builder.build_responder()
    };
    state.map_err(|_| SessionError::Internal)
}

fn write_step(
    state: &mut HandshakeState,
    session_id: u32,
    step: u8,
    out: &mut [u8],
) -> Result<usize, SessionError> {
    let mut noise = [0u8; NOISE_BUFFER];
    let length = state
        .write_message(&[], &mut noise)
        .map_err(|_| SessionError::Handshake)?;
    let body = noise.get(..length).ok_or(SessionError::Internal)?;
    Ok(wire::encode_handshake(session_id, step, body, out)?)
}

/// Parses a handshake datagram of the expected step and returns its session id
/// and Noise body.
fn handshake_body(datagram: &[u8], step: u8) -> Result<(u32, &[u8]), SessionError> {
    match wire::parse(datagram)? {
        Datagram::Handshake {
            session_id,
            step: found,
            body,
        } if found == step => Ok((session_id, body)),
        _ => Err(SessionError::UnexpectedDatagram),
    }
}

fn read_body(state: &mut HandshakeState, body: &[u8]) -> Result<(), SessionError> {
    let mut payload = [0u8; NOISE_BUFFER];
    match state.read_message(body, &mut payload) {
        // Our handshake messages carry no payload.
        Ok(0) => Ok(()),
        _ => Err(SessionError::Handshake),
    }
}

fn remote_key(state: &HandshakeState) -> Result<PublicKey, SessionError> {
    state
        .get_remote_static()
        .and_then(|key| <[u8; KEY_LEN]>::try_from(key).ok())
        .map(PublicKey::from_bytes)
        .ok_or(SessionError::Handshake)
}

fn into_session(
    state: HandshakeState,
    session_id: u32,
    remote: PublicKey,
) -> Result<Session, SessionError> {
    let hash =
        <[u8; 32]>::try_from(state.get_handshake_hash()).map_err(|_| SessionError::Internal)?;
    let transport = state
        .into_stateless_transport_mode()
        .map_err(|_| SessionError::Handshake)?;
    Ok(Session {
        transport,
        session_id,
        remote,
        handshake_hash: hash,
        next_counter: 0,
        replay: ReplayWindow::new(),
    })
}

/// The side that connects: sends step 1.
pub struct Initiator {
    state: HandshakeState,
    session_id: u32,
}

impl Initiator {
    /// Starts a handshake with `session_id` (pick it at random) and writes the
    /// first datagram into `out`. Returns its length.
    pub fn start(
        identity: &Identity,
        session_id: u32,
        out: &mut [u8],
    ) -> Result<(Self, usize), SessionError> {
        let mut state = handshake_state(identity, session_id, true)?;
        let length = write_step(&mut state, session_id, STEP_OFFER, out)?;
        Ok((Self { state, session_id }, length))
    }

    /// Processes the responder's answer. The responder's key is now known but
    /// not yet trusted: look at [`Challenge::remote_public_key`].
    pub fn receive_response(mut self, datagram: &[u8]) -> Result<Challenge, SessionError> {
        let (session_id, body) = handshake_body(datagram, STEP_RESPONSE)?;
        if session_id != self.session_id {
            return Err(SessionError::WrongSession);
        }
        read_body(&mut self.state, body)?;
        let remote = remote_key(&self.state)?;
        Ok(Challenge {
            state: self.state,
            session_id,
            remote,
        })
    }
}

impl fmt::Debug for Initiator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Initiator")
            .field("session_id", &self.session_id)
            .finish_non_exhaustive()
    }
}

/// The initiator knows the responder's key and decides whether to go on.
pub struct Challenge {
    state: HandshakeState,
    session_id: u32,
    remote: PublicKey,
}

impl Challenge {
    /// The key the responder proved it owns. Check it against the trust store.
    pub fn remote_public_key(&self) -> PublicKey {
        self.remote
    }

    /// Trusts the responder: sends the last handshake message (which reveals
    /// this machine's key) and returns the established session.
    pub fn accept(mut self, out: &mut [u8]) -> Result<(Session, usize), SessionError> {
        let length = write_step(&mut self.state, self.session_id, STEP_PROOF, out)?;
        let session = into_session(self.state, self.session_id, self.remote)?;
        Ok((session, length))
    }
}

impl fmt::Debug for Challenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Challenge")
            .field("session_id", &self.session_id)
            .field("remote", &self.remote)
            .finish_non_exhaustive()
    }
}

/// The side that is called: answers step 1 and waits for step 3.
pub struct Responder {
    state: HandshakeState,
    session_id: u32,
}

impl Responder {
    /// Processes the initiator's first datagram and writes the answer into `out`.
    ///
    /// This does the cryptographic work for any sender: only call it for
    /// datagrams the application is willing to answer (pairing mode, or a
    /// known address), and rate-limit it.
    pub fn receive_offer(
        identity: &Identity,
        datagram: &[u8],
        out: &mut [u8],
    ) -> Result<(Self, usize), SessionError> {
        let (session_id, body) = handshake_body(datagram, STEP_OFFER)?;
        let mut state = handshake_state(identity, session_id, false)?;
        read_body(&mut state, body)?;
        let length = write_step(&mut state, session_id, STEP_RESPONSE, out)?;
        Ok((Self { state, session_id }, length))
    }

    /// Processes the last handshake datagram. The initiator's key is now known
    /// but not yet trusted: look at [`Session::remote_public_key`] before using
    /// the session.
    pub fn receive_proof(mut self, datagram: &[u8]) -> Result<Session, SessionError> {
        let (session_id, body) = handshake_body(datagram, STEP_PROOF)?;
        if session_id != self.session_id {
            return Err(SessionError::WrongSession);
        }
        read_body(&mut self.state, body)?;
        if !self.state.is_handshake_finished() {
            return Err(SessionError::Handshake);
        }
        let remote = remote_key(&self.state)?;
        into_session(self.state, self.session_id, remote)
    }
}

impl fmt::Debug for Responder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Responder")
            .field("session_id", &self.session_id)
            .finish_non_exhaustive()
    }
}

/// An established encrypted session.
pub struct Session {
    transport: StatelessTransportState,
    session_id: u32,
    remote: PublicKey,
    handshake_hash: [u8; 32],
    next_counter: u64,
    replay: ReplayWindow,
}

impl Session {
    /// Identifier chosen by the initiator.
    pub fn session_id(&self) -> u32 {
        self.session_id
    }

    /// The peer's public key, authenticated by the handshake.
    pub fn remote_public_key(&self) -> PublicKey {
        self.remote
    }

    /// Hash of the whole handshake, identical on both sides.
    pub fn handshake_hash(&self) -> &[u8; 32] {
        &self.handshake_hash
    }

    /// Encrypts `message` into a datagram written to `out`. Returns its length.
    pub fn seal(&mut self, message: &Message<'_>, out: &mut [u8]) -> Result<usize, SessionError> {
        let counter = self.next_counter;
        if counter == u64::MAX {
            return Err(SessionError::Exhausted);
        }
        let mut plain = [0u8; MAX_DATAGRAM];
        let plain_length = message.encode(&mut plain)?;
        let plaintext = plain.get(..plain_length).ok_or(SessionError::Internal)?;

        let header_length = wire::encode_transport_header(self.session_id, counter, out)?;
        let (header, body) = out
            .split_at_mut_checked(header_length)
            .ok_or(WireError::BufferTooSmall)?;
        let encrypted = self
            .transport
            .write_message_with_additional_data(counter, header, plaintext, body)
            .map_err(|_| SessionError::Encrypt)?;
        let total = header_length + encrypted;
        if total > MAX_DATAGRAM {
            return Err(WireError::TooLarge.into());
        }
        self.next_counter = counter + 1;
        Ok(total)
    }

    /// Authenticates and decrypts a received datagram.
    ///
    /// `scratch` receives the plaintext, and the returned message borrows it.
    /// On any error the session is left unchanged.
    pub fn open<'s>(
        &mut self,
        datagram: &[u8],
        scratch: &'s mut [u8; MAX_DATAGRAM],
    ) -> Result<Message<'s>, SessionError> {
        let Datagram::Transport {
            session_id,
            counter,
            ciphertext,
        } = wire::parse(datagram)?
        else {
            return Err(SessionError::UnexpectedDatagram);
        };
        if session_id != self.session_id {
            return Err(SessionError::WrongSession);
        }
        if !self.replay.check(counter) {
            return Err(SessionError::Replay);
        }
        let header = datagram
            .get(..TRANSPORT_HEADER_LEN)
            .ok_or(WireError::Truncated)?;
        let length = self
            .transport
            .read_message_with_additional_data(counter, header, ciphertext, &mut scratch[..])
            .map_err(|_| SessionError::Decrypt)?;
        // Only an authenticated packet may move the replay window.
        self.replay.update(counter);
        let plaintext = scratch.get(..length).ok_or(SessionError::Internal)?;
        Ok(Message::decode(plaintext)?)
    }
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("session_id", &self.session_id)
            .field("remote", &self.remote)
            .field("next_counter", &self.next_counter)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust::{Trust, TrustStore};

    type Buffer = [u8; MAX_DATAGRAM];

    fn identities() -> (Identity, Identity) {
        (Identity::generate().unwrap(), Identity::generate().unwrap())
    }

    /// Runs the three handshake messages and returns every datagram too.
    struct Exchange {
        message1: Vec<u8>,
        message2: Vec<u8>,
        message3: Vec<u8>,
        initiator: Session,
        responder: Session,
    }

    fn exchange(a: &Identity, b: &Identity, session_id: u32) -> Exchange {
        let mut buffer: Buffer = [0; MAX_DATAGRAM];
        let (initiator, length) = Initiator::start(a, session_id, &mut buffer).unwrap();
        let message1 = buffer[..length].to_vec();
        let (responder, length) = Responder::receive_offer(b, &message1, &mut buffer).unwrap();
        let message2 = buffer[..length].to_vec();
        let challenge = initiator.receive_response(&message2).unwrap();
        assert_eq!(challenge.remote_public_key(), b.public());
        let (initiator, length) = challenge.accept(&mut buffer).unwrap();
        let message3 = buffer[..length].to_vec();
        let responder = responder.receive_proof(&message3).unwrap();
        Exchange {
            message1,
            message2,
            message3,
            initiator,
            responder,
        }
    }

    fn established() -> (Session, Session, Identity, Identity) {
        let (a, b) = identities();
        let exchange = exchange(&a, &b, 0xC0FF_EE01);
        (exchange.initiator, exchange.responder, a, b)
    }

    fn seal(session: &mut Session, message: &Message<'_>) -> Vec<u8> {
        let mut buffer: Buffer = [0; MAX_DATAGRAM];
        let length = session.seal(message, &mut buffer).unwrap();
        buffer[..length].to_vec()
    }

    #[test]
    fn both_sides_learn_each_others_key_and_share_the_transcript() {
        let (initiator, responder, a, b) = established();
        assert_eq!(initiator.remote_public_key(), b.public());
        assert_eq!(responder.remote_public_key(), a.public());
        assert_eq!(initiator.handshake_hash(), responder.handshake_hash());
        assert_eq!(initiator.session_id(), 0xC0FF_EE01);
        assert_eq!(responder.session_id(), 0xC0FF_EE01);
    }

    #[test]
    fn audio_ping_pong_and_bye_flow_in_both_directions() {
        let (mut initiator, mut responder, _, _) = established();
        let mut scratch: Buffer = [0; MAX_DATAGRAM];
        let frame = [0xAB; 60];
        let messages = [
            Message::Audio {
                seq: 7,
                data: &frame,
            },
            Message::Ping(42),
            Message::Pong(43),
            Message::Bye,
        ];
        for message in messages {
            let datagram = seal(&mut initiator, &message);
            assert_eq!(responder.open(&datagram, &mut scratch), Ok(message));
            let datagram = seal(&mut responder, &message);
            assert_eq!(initiator.open(&datagram, &mut scratch), Ok(message));
        }
    }

    #[test]
    fn the_largest_audio_packet_fits_in_a_datagram() {
        let (mut initiator, mut responder, _, _) = established();
        let data = [0x5A; wire::MAX_AUDIO_PAYLOAD];
        let message = Message::Audio {
            seq: 1,
            data: &data,
        };
        let datagram = seal(&mut initiator, &message);
        assert!(datagram.len() <= MAX_DATAGRAM);
        let mut scratch: Buffer = [0; MAX_DATAGRAM];
        assert_eq!(responder.open(&datagram, &mut scratch), Ok(message));
    }

    #[test]
    fn traffic_is_actually_encrypted() {
        let (mut initiator, _, _, _) = established();
        let secret = [0x77; 48];
        let datagram = seal(
            &mut initiator,
            &Message::Audio {
                seq: 0,
                data: &secret,
            },
        );
        assert!(
            !datagram
                .windows(secret.len())
                .any(|window| window == secret)
        );
    }

    #[test]
    fn a_replayed_datagram_is_rejected_and_the_original_still_counts() {
        let (mut initiator, mut responder, _, _) = established();
        let mut scratch: Buffer = [0; MAX_DATAGRAM];
        let datagram = seal(&mut initiator, &Message::Ping(1));
        assert!(responder.open(&datagram, &mut scratch).is_ok());
        assert_eq!(
            responder.open(&datagram, &mut scratch),
            Err(SessionError::Replay)
        );
    }

    #[test]
    fn reordered_packets_are_accepted_once_each() {
        let (mut initiator, mut responder, _, _) = established();
        let mut scratch: Buffer = [0; MAX_DATAGRAM];
        let datagrams: Vec<Vec<u8>> = (0..5)
            .map(|token| seal(&mut initiator, &Message::Ping(token)))
            .collect();
        for index in [0, 3, 1, 4, 2] {
            assert_eq!(
                responder.open(&datagrams[index], &mut scratch),
                Ok(Message::Ping(index as u64))
            );
        }
        for datagram in &datagrams {
            assert_eq!(
                responder.open(datagram, &mut scratch),
                Err(SessionError::Replay)
            );
        }
    }

    #[test]
    fn packets_older_than_the_window_are_rejected() {
        let (mut initiator, mut responder, _, _) = established();
        let mut scratch: Buffer = [0; MAX_DATAGRAM];
        let datagrams: Vec<Vec<u8>> = (0..200)
            .map(|token| seal(&mut initiator, &Message::Ping(token)))
            .collect();
        assert!(responder.open(&datagrams[199], &mut scratch).is_ok());
        assert_eq!(
            responder.open(&datagrams[0], &mut scratch),
            Err(SessionError::Replay)
        );
        assert!(responder.open(&datagrams[199 - 100], &mut scratch).is_ok());
    }

    #[test]
    fn flipping_any_single_bit_of_a_datagram_is_detected() {
        let (mut initiator, mut responder, _, _) = established();
        let mut scratch: Buffer = [0; MAX_DATAGRAM];
        let frame = [0x11; 40];
        let original = seal(
            &mut initiator,
            &Message::Audio {
                seq: 9,
                data: &frame,
            },
        );
        for byte in 0..original.len() {
            for bit in 0..8 {
                let mut tampered = original.clone();
                tampered[byte] ^= 1 << bit;
                assert!(
                    responder.open(&tampered, &mut scratch).is_err(),
                    "byte {byte} bit {bit} was accepted"
                );
            }
        }
        // Forged packets left no trace: the genuine one is still accepted.
        assert_eq!(
            responder.open(&original, &mut scratch),
            Ok(Message::Audio {
                seq: 9,
                data: &frame
            })
        );
    }

    #[test]
    fn every_truncation_is_rejected() {
        let (mut initiator, mut responder, _, _) = established();
        let mut scratch: Buffer = [0; MAX_DATAGRAM];
        let original = seal(&mut initiator, &Message::Ping(5));
        for cut in 0..original.len() {
            assert!(
                responder.open(&original[..cut], &mut scratch).is_err(),
                "cut {cut}"
            );
        }
        assert!(responder.open(&original, &mut scratch).is_ok());
    }

    #[test]
    fn a_packet_cannot_be_reflected_back_to_its_sender() {
        let (mut initiator, _, _, _) = established();
        let mut scratch: Buffer = [0; MAX_DATAGRAM];
        let datagram = seal(&mut initiator, &Message::Ping(1));
        assert_eq!(
            initiator.open(&datagram, &mut scratch),
            Err(SessionError::Decrypt)
        );
    }

    #[test]
    fn another_session_cannot_read_or_inject_packets() {
        let (a, b) = identities();
        let mut first = exchange(&a, &b, 1);
        let mut second = exchange(&a, &b, 2);
        let mut scratch: Buffer = [0; MAX_DATAGRAM];
        let datagram = seal(&mut first.initiator, &Message::Ping(1));
        assert_eq!(
            second.responder.open(&datagram, &mut scratch),
            Err(SessionError::WrongSession)
        );
        // Same identities, even forcing the session id: the keys differ.
        let mut forged = datagram.clone();
        forged[3..7].copy_from_slice(&2u32.to_be_bytes());
        assert_eq!(
            second.responder.open(&forged, &mut scratch),
            Err(SessionError::Decrypt)
        );
    }

    #[test]
    fn a_tampered_second_message_never_completes_the_handshake() {
        let (a, b) = identities();
        let length = exchange(&a, &b, 5).message2.len();
        for byte in 0..length {
            for bit in 0..8 {
                let mut buffer: Buffer = [0; MAX_DATAGRAM];
                let (initiator, n) = Initiator::start(&a, 5, &mut buffer).unwrap();
                let message1 = buffer[..n].to_vec();
                let (_, n) = Responder::receive_offer(&b, &message1, &mut buffer).unwrap();
                let mut message2 = buffer[..n].to_vec();
                message2[byte] ^= 1 << bit;
                assert!(
                    initiator.receive_response(&message2).is_err(),
                    "byte {byte} bit {bit}"
                );
            }
        }
    }

    #[test]
    fn a_tampered_third_message_never_completes_the_handshake() {
        let (a, b) = identities();
        let length = exchange(&a, &b, 6).message3.len();
        for byte in 0..length {
            for bit in 0..8 {
                let mut buffer: Buffer = [0; MAX_DATAGRAM];
                let (initiator, n) = Initiator::start(&a, 6, &mut buffer).unwrap();
                let message1 = buffer[..n].to_vec();
                let (responder, n) = Responder::receive_offer(&b, &message1, &mut buffer).unwrap();
                let message2 = buffer[..n].to_vec();
                let challenge = initiator.receive_response(&message2).unwrap();
                let (_, n) = challenge.accept(&mut buffer).unwrap();
                let mut message3 = buffer[..n].to_vec();
                message3[byte] ^= 1 << bit;
                assert!(
                    responder.receive_proof(&message3).is_err(),
                    "byte {byte} bit {bit}"
                );
            }
        }
    }

    #[test]
    fn a_tampered_first_message_is_caught_by_one_side_or_the_other() {
        let (a, b) = identities();
        let length = exchange(&a, &b, 7).message1.len();
        for byte in 0..length {
            for bit in 0..8 {
                let mut buffer: Buffer = [0; MAX_DATAGRAM];
                let (initiator, n) = Initiator::start(&a, 7, &mut buffer).unwrap();
                let mut message1 = buffer[..n].to_vec();
                message1[byte] ^= 1 << bit;
                let completed = Responder::receive_offer(&b, &message1, &mut buffer)
                    .ok()
                    .and_then(|(_, n)| initiator.receive_response(&buffer[..n]).ok());
                assert!(completed.is_none(), "byte {byte} bit {bit}");
            }
        }
    }

    #[test]
    fn handshake_messages_out_of_order_or_for_another_session_are_refused() {
        let (a, b) = identities();
        let handshake = exchange(&a, &b, 8);
        let mut buffer: Buffer = [0; MAX_DATAGRAM];

        // The responder only accepts step 1, the initiator only step 2.
        assert!(Responder::receive_offer(&b, &handshake.message2, &mut buffer).is_err());
        assert!(Responder::receive_offer(&b, &handshake.message3, &mut buffer).is_err());
        let (initiator, _) = Initiator::start(&a, 9, &mut buffer).unwrap();
        assert!(initiator.receive_response(&handshake.message1).is_err());

        // A reply from another session (different id) is refused.
        let (initiator, _) = Initiator::start(&a, 10, &mut buffer).unwrap();
        assert_eq!(
            initiator.receive_response(&handshake.message2).unwrap_err(),
            SessionError::WrongSession
        );
    }

    #[test]
    fn a_man_in_the_middle_is_exposed_by_the_trust_store() {
        let (alice, bob) = identities();
        let mallory = Identity::generate().unwrap();
        let mut trusted = TrustStore::new();
        trusted.trust(bob.public(), "Bob").unwrap();

        // Alice believes she calls Bob, but Mallory answers.
        let mut buffer: Buffer = [0; MAX_DATAGRAM];
        let (initiator, n) = Initiator::start(&alice, 11, &mut buffer).unwrap();
        let offer = buffer[..n].to_vec();
        let (_, n) = Responder::receive_offer(&mallory, &offer, &mut buffer).unwrap();
        let challenge = initiator.receive_response(&buffer[..n]).unwrap();

        assert_ne!(challenge.remote_public_key(), bob.public());
        assert_ne!(
            challenge.remote_public_key().fingerprint(),
            bob.public().fingerprint()
        );
        assert!(matches!(
            trusted.classify(&challenge.remote_public_key(), "Bob"),
            Trust::KeyChanged(_)
        ));
    }

    #[test]
    fn pairing_then_reconnecting_needs_no_new_confirmation() {
        let (alice, bob) = identities();
        let mut alice_trusts = TrustStore::new();

        // First contact: Bob's key is unknown, the user compares fingerprints.
        let first = exchange(&alice, &bob, 12);
        assert_eq!(
            alice_trusts.classify(&first.initiator.remote_public_key(), "Bob"),
            Trust::Unknown
        );
        alice_trusts
            .trust(first.initiator.remote_public_key(), "Bob")
            .unwrap();

        // Later, even with a brand new session, the same key is trusted.
        let again = exchange(&alice, &bob, 13);
        assert!(matches!(
            alice_trusts.classify(&again.initiator.remote_public_key(), "Bob"),
            Trust::Trusted(_)
        ));
        assert_ne!(
            first.initiator.handshake_hash(),
            again.initiator.handshake_hash()
        );
    }

    #[test]
    fn small_output_buffers_are_reported() {
        let (mut initiator, _, _, _) = established();
        let mut tiny = [0u8; 20];
        assert!(initiator.seal(&Message::Ping(1), &mut tiny).is_err());
        let (a, _) = identities();
        assert!(Initiator::start(&a, 1, &mut tiny).is_err());
        // A failed seal does not consume a counter: the next one still works.
        let mut buffer: Buffer = [0; MAX_DATAGRAM];
        assert!(initiator.seal(&Message::Ping(1), &mut buffer).is_ok());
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

    #[test]
    fn random_garbage_never_panics_and_is_never_accepted() {
        let (a, b) = identities();
        let (mut initiator, mut responder, _, _) = established();
        let mut rng = XorShift(0xDEAD_BEEF_CAFE_F00D);
        let mut scratch: Buffer = [0; MAX_DATAGRAM];
        let mut out: Buffer = [0; MAX_DATAGRAM];
        for round in 0..3_000 {
            let length = (rng.next() % 150) as usize;
            let mut bytes: Vec<u8> = (0..length).map(|_| rng.next() as u8).collect();
            if round % 2 == 0 && bytes.len() >= 7 {
                bytes[0] = wire::MAGIC;
                bytes[1] = wire::VERSION;
                bytes[2] = 1 + (rng.next() % 2) as u8;
                bytes[3..7].copy_from_slice(&0xC0FF_EE01u32.to_be_bytes());
            }
            assert!(responder.open(&bytes, &mut scratch).is_err());
            assert!(initiator.open(&bytes, &mut scratch).is_err());
            let _ = Responder::receive_offer(&b, &bytes, &mut out);
            if let Ok((init, _)) = Initiator::start(&a, 99, &mut out) {
                assert!(init.receive_response(&bytes).is_err());
            }
        }
    }
}
