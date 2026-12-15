//! Wire format of DualVoice 2 datagrams.
//!
//! Everything received from the network goes through the parsers in this
//! module, so they are strict and never panic whatever the bytes are.
//!
//! ```text
//! every datagram   'D' | version (2) | kind
//! handshake        header | session id (u32) | step (u8) | Noise message
//! transport        header | session id (u32) | counter (u64) | AEAD ciphertext
//! announcement     header | fingerprint (10) | audio port (u16) | name length (u8) | name
//! ```
//!
//! All integers are big endian. The plaintext inside a transport datagram is a
//! [`Message`].

use std::fmt;

use crate::identity::{FINGERPRINT_LEN, Fingerprint};

/// First byte of every datagram.
pub const MAGIC: u8 = b'D';
/// Protocol version carried in every datagram.
pub const VERSION: u8 = 2;
/// Largest datagram this protocol produces or accepts.
pub const MAX_DATAGRAM: usize = 1200;
/// Largest audio payload in a single message (one 10 ms Opus frame is far smaller).
pub const MAX_AUDIO_PAYLOAD: usize = 1000;
/// Longest machine name, in characters.
pub const MAX_NAME_CHARS: usize = 32;

/// Size of `'D' | version | kind`.
pub const HEADER_LEN: usize = 3;
/// Size of the header of a transport datagram (header, session id, counter).
pub const TRANSPORT_HEADER_LEN: usize = HEADER_LEN + 4 + 8;

const KIND_HANDSHAKE: u8 = 1;
const KIND_TRANSPORT: u8 = 2;
const KIND_ANNOUNCE: u8 = 3;

const MESSAGE_AUDIO: u8 = 1;
const MESSAGE_PING: u8 = 2;
const MESSAGE_PONG: u8 = 3;
const MESSAGE_BYE: u8 = 4;
const MESSAGE_PRESENCE: u8 = 5;

/// A datagram could not be parsed or produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireError {
    /// The datagram ends before a complete field.
    Truncated,
    /// The first byte is not [`MAGIC`].
    BadMagic,
    /// The protocol version is not supported.
    UnsupportedVersion,
    /// The datagram kind is not known.
    UnknownKind,
    /// The message type is not known.
    UnknownMessage,
    /// Bytes remain after a complete message.
    TrailingBytes,
    /// A payload or datagram exceeds the size limits.
    TooLarge,
    /// The machine name is empty, too long or contains control characters.
    InvalidName,
    /// The output buffer is too small.
    BufferTooSmall,
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Truncated => "datagram is truncated",
            Self::BadMagic => "not a DualVoice datagram",
            Self::UnsupportedVersion => "unsupported protocol version",
            Self::UnknownKind => "unknown datagram kind",
            Self::UnknownMessage => "unknown message type",
            Self::TrailingBytes => "unexpected bytes after the message",
            Self::TooLarge => "datagram or payload too large",
            Self::InvalidName => "invalid machine name",
            Self::BufferTooSmall => "output buffer too small",
        })
    }
}

impl std::error::Error for WireError {}

/// Checks that a machine name can be shown and announced.
///
/// A name has 1 to [`MAX_NAME_CHARS`] characters, is not only whitespace and
/// contains no control character.
pub fn validate_name(name: &str) -> Result<(), WireError> {
    let length = name.chars().count();
    if length == 0
        || length > MAX_NAME_CHARS
        || name.trim().is_empty()
        || name.chars().any(char::is_control)
    {
        return Err(WireError::InvalidName);
    }
    Ok(())
}

/// Cursor over received bytes; every read is bounds checked.
struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { rest: bytes }
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], WireError> {
        let (head, tail) = self
            .rest
            .split_at_checked(length)
            .ok_or(WireError::Truncated)?;
        self.rest = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], WireError> {
        <[u8; N]>::try_from(self.take(N)?).map_err(|_| WireError::Truncated)
    }

    fn u8(&mut self) -> Result<u8, WireError> {
        let [byte] = self.array::<1>()?;
        Ok(byte)
    }

    fn u16(&mut self) -> Result<u16, WireError> {
        Ok(u16::from_be_bytes(self.array()?))
    }

    fn u32(&mut self) -> Result<u32, WireError> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64, WireError> {
        Ok(u64::from_be_bytes(self.array()?))
    }

    fn remaining(self) -> &'a [u8] {
        self.rest
    }
}

/// Cursor over an output buffer; every write is bounds checked.
struct Writer<'a> {
    buffer: &'a mut [u8],
    length: usize,
}

impl<'a> Writer<'a> {
    fn new(buffer: &'a mut [u8]) -> Self {
        Self { buffer, length: 0 }
    }

    fn put(&mut self, bytes: &[u8]) -> Result<(), WireError> {
        let end = self
            .length
            .checked_add(bytes.len())
            .ok_or(WireError::BufferTooSmall)?;
        self.buffer
            .get_mut(self.length..end)
            .ok_or(WireError::BufferTooSmall)?
            .copy_from_slice(bytes);
        self.length = end;
        Ok(())
    }

    fn header(&mut self, kind: u8) -> Result<(), WireError> {
        self.put(&[MAGIC, VERSION, kind])
    }

    fn finish(self) -> usize {
        self.length
    }
}

/// A discovery announcement broadcast on the local network.
///
/// It is **not** authenticated: anyone on the LAN can send one. The identity of
/// a machine is only proven by the handshake, and the user confirms it by
/// comparing fingerprints when pairing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announcement {
    /// Machine name chosen by its user.
    pub name: String,
    /// Fingerprint of the machine's public key.
    pub fingerprint: Fingerprint,
    /// UDP port where the machine receives voice traffic.
    pub audio_port: u16,
}

/// A parsed datagram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Datagram<'a> {
    /// A Noise handshake message.
    Handshake {
        /// Identifier chosen by the initiator for this session.
        session_id: u32,
        /// Handshake step, 1 to 3.
        step: u8,
        /// The Noise message.
        body: &'a [u8],
    },
    /// An encrypted message of an established session.
    Transport {
        /// Session identifier.
        session_id: u32,
        /// Per-direction packet counter, also used as the cipher nonce.
        counter: u64,
        /// Ciphertext with its authentication tag.
        ciphertext: &'a [u8],
    },
    /// A discovery announcement.
    Announce(Announcement),
}

/// Parses a received datagram.
pub fn parse(datagram: &[u8]) -> Result<Datagram<'_>, WireError> {
    if datagram.len() > MAX_DATAGRAM {
        return Err(WireError::TooLarge);
    }
    let mut reader = Reader::new(datagram);
    if reader.u8()? != MAGIC {
        return Err(WireError::BadMagic);
    }
    if reader.u8()? != VERSION {
        return Err(WireError::UnsupportedVersion);
    }
    match reader.u8()? {
        KIND_HANDSHAKE => {
            let session_id = reader.u32()?;
            let step = reader.u8()?;
            Ok(Datagram::Handshake {
                session_id,
                step,
                body: reader.remaining(),
            })
        }
        KIND_TRANSPORT => {
            let session_id = reader.u32()?;
            let counter = reader.u64()?;
            Ok(Datagram::Transport {
                session_id,
                counter,
                ciphertext: reader.remaining(),
            })
        }
        KIND_ANNOUNCE => {
            let fingerprint = Fingerprint::from_bytes(reader.array::<FINGERPRINT_LEN>()?);
            let audio_port = reader.u16()?;
            let length = usize::from(reader.u8()?);
            let name =
                std::str::from_utf8(reader.take(length)?).map_err(|_| WireError::InvalidName)?;
            validate_name(name)?;
            if !reader.remaining().is_empty() {
                return Err(WireError::TrailingBytes);
            }
            Ok(Datagram::Announce(Announcement {
                name: name.to_string(),
                fingerprint,
                audio_port,
            }))
        }
        _ => Err(WireError::UnknownKind),
    }
}

/// Writes a handshake datagram and returns its length.
pub fn encode_handshake(
    session_id: u32,
    step: u8,
    body: &[u8],
    out: &mut [u8],
) -> Result<usize, WireError> {
    let mut writer = Writer::new(out);
    writer.header(KIND_HANDSHAKE)?;
    writer.put(&session_id.to_be_bytes())?;
    writer.put(&[step])?;
    writer.put(body)?;
    check_size(writer.finish())
}

/// Writes the header of a transport datagram and returns its length
/// ([`TRANSPORT_HEADER_LEN`]). The ciphertext is appended by the caller.
pub fn encode_transport_header(
    session_id: u32,
    counter: u64,
    out: &mut [u8],
) -> Result<usize, WireError> {
    let mut writer = Writer::new(out);
    writer.header(KIND_TRANSPORT)?;
    writer.put(&session_id.to_be_bytes())?;
    writer.put(&counter.to_be_bytes())?;
    Ok(writer.finish())
}

/// Writes a discovery announcement and returns its length.
pub fn encode_announcement(
    announcement: &Announcement,
    out: &mut [u8],
) -> Result<usize, WireError> {
    validate_name(&announcement.name)?;
    let name = announcement.name.as_bytes();
    let length = u8::try_from(name.len()).map_err(|_| WireError::InvalidName)?;
    let mut writer = Writer::new(out);
    writer.header(KIND_ANNOUNCE)?;
    writer.put(announcement.fingerprint.as_bytes())?;
    writer.put(&announcement.audio_port.to_be_bytes())?;
    writer.put(&[length])?;
    writer.put(name)?;
    Ok(writer.finish())
}

fn check_size(length: usize) -> Result<usize, WireError> {
    if length > MAX_DATAGRAM {
        Err(WireError::TooLarge)
    } else {
        Ok(length)
    }
}

/// The plaintext carried inside an encrypted transport datagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message<'a> {
    /// One encoded audio frame.
    Audio {
        /// Frame sequence number, used by the jitter buffer.
        seq: u32,
        /// Encoded audio (Opus).
        data: &'a [u8],
    },
    /// Latency probe; the peer answers with [`Message::Pong`] and the same token.
    Ping(u64),
    /// Answer to a [`Message::Ping`].
    Pong(u64),
    /// The sender is hanging up.
    Bye,
    /// Whether the sender is taking part in the call (repeated regularly).
    Presence(bool),
}

impl<'a> Message<'a> {
    /// Writes the message and returns its length.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, WireError> {
        let mut writer = Writer::new(out);
        match self {
            Self::Audio { seq, data } => {
                if data.len() > MAX_AUDIO_PAYLOAD {
                    return Err(WireError::TooLarge);
                }
                writer.put(&[MESSAGE_AUDIO])?;
                writer.put(&seq.to_be_bytes())?;
                writer.put(data)?;
            }
            Self::Ping(token) => {
                writer.put(&[MESSAGE_PING])?;
                writer.put(&token.to_be_bytes())?;
            }
            Self::Pong(token) => {
                writer.put(&[MESSAGE_PONG])?;
                writer.put(&token.to_be_bytes())?;
            }
            Self::Bye => writer.put(&[MESSAGE_BYE])?,
            Self::Presence(joined) => writer.put(&[MESSAGE_PRESENCE, u8::from(*joined)])?,
        }
        Ok(writer.finish())
    }

    /// Parses a decrypted message.
    pub fn decode(bytes: &'a [u8]) -> Result<Self, WireError> {
        let mut reader = Reader::new(bytes);
        let message = match reader.u8()? {
            MESSAGE_AUDIO => {
                let seq = reader.u32()?;
                let data = reader.remaining();
                if data.len() > MAX_AUDIO_PAYLOAD {
                    return Err(WireError::TooLarge);
                }
                return Ok(Self::Audio { seq, data });
            }
            MESSAGE_PING => Self::Ping(reader.u64()?),
            MESSAGE_PONG => Self::Pong(reader.u64()?),
            MESSAGE_BYE => Self::Bye,
            MESSAGE_PRESENCE => match reader.u8()? {
                0 => Self::Presence(false),
                1 => Self::Presence(true),
                _ => return Err(WireError::UnknownMessage),
            },
            _ => return Err(WireError::UnknownMessage),
        };
        if reader.remaining().is_empty() {
            Ok(message)
        } else {
            Err(WireError::TrailingBytes)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fingerprint() -> Fingerprint {
        Fingerprint::from_bytes([1, 2, 3, 4, 5, 6, 7, 8, 9, 10])
    }

    fn announcement(name: &str) -> Announcement {
        Announcement {
            name: name.to_string(),
            fingerprint: fingerprint(),
            audio_port: 39472,
        }
    }

    #[test]
    fn announcements_round_trip() {
        for name in [
            "PC",
            "Salon — Yann",
            "日本語のマシン",
            &"x".repeat(MAX_NAME_CHARS),
        ] {
            let mut buffer = [0u8; MAX_DATAGRAM];
            let length = encode_announcement(&announcement(name), &mut buffer).unwrap();
            assert_eq!(
                parse(&buffer[..length]),
                Ok(Datagram::Announce(announcement(name))),
                "{name}"
            );
        }
    }

    #[test]
    fn invalid_names_are_refused_both_ways() {
        let long = "x".repeat(MAX_NAME_CHARS + 1);
        for name in ["", "   ", "tab\there", "new\nline", "nul\0", long.as_str()] {
            let mut buffer = [0u8; MAX_DATAGRAM];
            assert_eq!(
                encode_announcement(&announcement(name), &mut buffer),
                Err(WireError::InvalidName),
                "{name:?}"
            );
        }
        // A forged datagram carrying a bad name is refused on receipt.
        let mut forged = vec![MAGIC, VERSION, KIND_ANNOUNCE];
        forged.extend_from_slice(&[0; FINGERPRINT_LEN]);
        forged.extend_from_slice(&39472u16.to_be_bytes());
        forged.push(3);
        forged.extend_from_slice(b"a\x07b");
        assert_eq!(parse(&forged), Err(WireError::InvalidName));
        // Invalid UTF-8.
        let mut forged = vec![MAGIC, VERSION, KIND_ANNOUNCE];
        forged.extend_from_slice(&[0; FINGERPRINT_LEN]);
        forged.extend_from_slice(&39472u16.to_be_bytes());
        forged.push(2);
        forged.extend_from_slice(&[0xFF, 0xFE]);
        assert_eq!(parse(&forged), Err(WireError::InvalidName));
    }

    #[test]
    fn handshake_and_transport_headers_round_trip() {
        let mut buffer = [0u8; MAX_DATAGRAM];
        let length = encode_handshake(0xAABB_CCDD, 2, b"noise", &mut buffer).unwrap();
        assert_eq!(
            parse(&buffer[..length]),
            Ok(Datagram::Handshake {
                session_id: 0xAABB_CCDD,
                step: 2,
                body: b"noise"
            })
        );

        let header_length = encode_transport_header(7, u64::MAX - 1, &mut buffer).unwrap();
        assert_eq!(header_length, TRANSPORT_HEADER_LEN);
        buffer[header_length..header_length + 3].copy_from_slice(b"abc");
        assert_eq!(
            parse(&buffer[..header_length + 3]),
            Ok(Datagram::Transport {
                session_id: 7,
                counter: u64::MAX - 1,
                ciphertext: b"abc"
            })
        );
    }

    #[test]
    fn messages_round_trip() {
        let audio = [9u8; 40];
        let messages = [
            Message::Audio {
                seq: u32::MAX,
                data: &audio,
            },
            Message::Audio { seq: 0, data: &[] },
            Message::Audio {
                seq: 1,
                data: &[0; MAX_AUDIO_PAYLOAD],
            },
            Message::Ping(0),
            Message::Pong(u64::MAX),
            Message::Bye,
            Message::Presence(true),
            Message::Presence(false),
        ];
        for message in messages {
            let mut buffer = [0u8; MAX_DATAGRAM];
            let length = message.encode(&mut buffer).unwrap();
            assert_eq!(Message::decode(&buffer[..length]), Ok(message));
        }
    }

    #[test]
    fn oversized_audio_is_refused() {
        let data = [0u8; MAX_AUDIO_PAYLOAD + 1];
        let mut buffer = [0u8; MAX_DATAGRAM + 100];
        assert_eq!(
            Message::Audio {
                seq: 0,
                data: &data
            }
            .encode(&mut buffer),
            Err(WireError::TooLarge)
        );
        let mut raw = vec![MESSAGE_AUDIO, 0, 0, 0, 0];
        raw.extend_from_slice(&data);
        assert_eq!(Message::decode(&raw), Err(WireError::TooLarge));
    }

    #[test]
    fn bad_headers_are_refused() {
        assert_eq!(parse(&[]), Err(WireError::Truncated));
        assert_eq!(parse(b"X\x02\x01"), Err(WireError::BadMagic));
        assert_eq!(parse(b"D\x01\x01"), Err(WireError::UnsupportedVersion));
        assert_eq!(parse(b"D\x02\x09"), Err(WireError::UnknownKind));
        assert_eq!(
            parse(&vec![MAGIC; MAX_DATAGRAM + 1]),
            Err(WireError::TooLarge)
        );
        assert_eq!(Message::decode(&[]), Err(WireError::Truncated));
        assert_eq!(Message::decode(&[99]), Err(WireError::UnknownMessage));
        assert_eq!(
            Message::decode(&[MESSAGE_BYE, 0]),
            Err(WireError::TrailingBytes)
        );
        assert_eq!(
            Message::decode(&[MESSAGE_PING, 1, 2]),
            Err(WireError::Truncated)
        );
    }

    #[test]
    fn every_truncation_of_a_valid_datagram_is_handled() {
        let mut buffer = [0u8; MAX_DATAGRAM];
        let length = encode_announcement(&announcement("Machine"), &mut buffer).unwrap();
        for cut in 0..length {
            assert!(parse(&buffer[..cut]).is_err(), "cut at {cut}");
        }
        assert!(parse(&buffer[..length]).is_ok());
    }

    #[test]
    fn small_buffers_are_reported_not_overrun() {
        let mut tiny = [0u8; 4];
        assert_eq!(
            encode_announcement(&announcement("Machine"), &mut tiny),
            Err(WireError::BufferTooSmall)
        );
        assert_eq!(
            encode_handshake(1, 1, b"x", &mut tiny),
            Err(WireError::BufferTooSmall)
        );
        assert_eq!(
            encode_transport_header(1, 1, &mut tiny),
            Err(WireError::BufferTooSmall)
        );
        assert_eq!(
            Message::Ping(1).encode(&mut tiny),
            Err(WireError::BufferTooSmall)
        );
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
    fn random_bytes_never_panic_any_parser() {
        let mut rng = XorShift(0x1234_5678_9ABC_DEF1);
        for round in 0..20_000 {
            let length = (rng.next() % 80) as usize;
            let mut bytes: Vec<u8> = (0..length).map(|_| rng.next() as u8).collect();
            // Half of the inputs start like real datagrams to reach deeper code.
            if round % 2 == 0 && bytes.len() >= 3 {
                bytes[0] = MAGIC;
                bytes[1] = VERSION;
                bytes[2] = (rng.next() % 4) as u8;
            }
            let _ = parse(&bytes);
            let _ = Message::decode(&bytes);
        }
    }
}
