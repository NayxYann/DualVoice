//! Long-term identity of a machine: an X25519 key pair and its fingerprint.
//!
//! The private key never leaves this type except through
//! [`Identity::private_bytes`], which the platform layer uses to store it with
//! restricted permissions. The fingerprint is what users compare when pairing.

use blake2::{Blake2s256, Digest};
use std::fmt;
use std::str::FromStr;
use x25519_dalek::StaticSecret;
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::hex;

/// Length in bytes of X25519 keys.
pub const KEY_LEN: usize = 32;
/// Length in bytes of a [`Fingerprint`] (80 bits).
pub const FINGERPRINT_LEN: usize = 10;

/// Noise pattern shared by every DualVoice 2 handshake.
pub(crate) const NOISE_PATTERN: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";

/// Domain separation so a fingerprint cannot be confused with another hash.
const FINGERPRINT_DOMAIN: &[u8] = b"DualVoice key fingerprint v1";

/// A machine's public key.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct PublicKey([u8; KEY_LEN]);

impl PublicKey {
    /// Wraps raw key bytes.
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(bytes)
    }

    /// Raw key bytes.
    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }

    /// Lowercase hexadecimal form, used in configuration files.
    pub fn to_hex(&self) -> String {
        hex::encode(&self.0)
    }

    /// Parses the form produced by [`Self::to_hex`].
    pub fn from_hex(text: &str) -> Option<Self> {
        hex::decode::<KEY_LEN>(text).map(Self)
    }

    /// Short, human-comparable digest of this key.
    pub fn fingerprint(&self) -> Fingerprint {
        let mut hasher = Blake2s256::new();
        hasher.update(FINGERPRINT_DOMAIN);
        hasher.update(self.0);
        let digest = hasher.finalize();
        let mut out = [0u8; FINGERPRINT_LEN];
        for (target, source) in out.iter_mut().zip(digest.iter()) {
            *target = *source;
        }
        Fingerprint(out)
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({})", self.fingerprint())
    }
}

/// 80-bit digest of a public key, shown as `AAAA BBBB CCCC DDDD EEEE`.
///
/// Two people compare these on both screens when pairing. 80 bits is long
/// enough that grinding a key to match a target fingerprint is not practical.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fingerprint([u8; FINGERPRINT_LEN]);

impl Fingerprint {
    /// Wraps raw fingerprint bytes (as received in a discovery announcement).
    pub fn from_bytes(bytes: [u8; FINGERPRINT_LEN]) -> Self {
        Self(bytes)
    }

    /// Raw fingerprint bytes.
    pub fn as_bytes(&self) -> &[u8; FINGERPRINT_LEN] {
        &self.0
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = hex::encode(&self.0).to_uppercase();
        for (index, chunk) in text.as_bytes().chunks(4).enumerate() {
            if index > 0 {
                f.write_str(" ")?;
            }
            f.write_str(std::str::from_utf8(chunk).unwrap_or(""))?;
        }
        Ok(())
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Fingerprint({self})")
    }
}

/// The text is not a valid fingerprint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseFingerprintError;

impl fmt::Display for ParseFingerprintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a fingerprint is 20 hexadecimal digits")
    }
}

impl std::error::Error for ParseFingerprintError {}

impl FromStr for Fingerprint {
    type Err = ParseFingerprintError;

    /// Accepts any case and ignores spaces, dashes and colons between digits.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let compact: String = text
            .chars()
            .filter(|c| !matches!(c, ' ' | '-' | ':'))
            .collect();
        hex::decode::<FINGERPRINT_LEN>(&compact)
            .map(Self)
            .ok_or(ParseFingerprintError)
    }
}

/// Failure while creating or loading an identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityError {
    /// The system random number generator failed.
    Random,
    /// The stored private key is not 64 hexadecimal digits.
    InvalidKey,
}

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Random => f.write_str("the system random number generator failed"),
            Self::InvalidKey => f.write_str("the stored private key is invalid"),
        }
    }
}

impl std::error::Error for IdentityError {}

/// This machine's key pair. The private key is erased from memory on drop.
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct Identity {
    private: [u8; KEY_LEN],
    #[zeroize(skip)]
    public: PublicKey,
}

impl Identity {
    /// Creates a new random identity.
    pub fn generate() -> Result<Self, IdentityError> {
        let params = NOISE_PATTERN.parse().map_err(|_| IdentityError::Random)?;
        let mut pair = snow::Builder::new(params)
            .generate_keypair()
            .map_err(|_| IdentityError::Random)?;
        let key = <[u8; KEY_LEN]>::try_from(pair.private.as_slice());
        pair.private.zeroize();
        key.map(Self::from_private)
            .map_err(|_| IdentityError::Random)
    }

    /// Rebuilds an identity from its stored private key.
    pub fn from_private(private: [u8; KEY_LEN]) -> Self {
        let secret = StaticSecret::from(private);
        let public = PublicKey(x25519_dalek::PublicKey::from(&secret).to_bytes());
        Self { private, public }
    }

    /// Parses the form produced by [`Self::private_hex`].
    pub fn from_private_hex(text: &str) -> Result<Self, IdentityError> {
        hex::decode::<KEY_LEN>(text.trim())
            .map(Self::from_private)
            .ok_or(IdentityError::InvalidKey)
    }

    /// Private key as hexadecimal, for storage in a file only the user can read.
    pub fn private_hex(&self) -> String {
        hex::encode(&self.private)
    }

    /// This machine's public key.
    pub fn public(&self) -> PublicKey {
        self.public
    }

    /// Fingerprint of this machine's public key.
    pub fn fingerprint(&self) -> Fingerprint {
        self.public.fingerprint()
    }

    pub(crate) fn private_bytes(&self) -> &[u8; KEY_LEN] {
        &self.private
    }
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print the private key.
        f.debug_struct("Identity")
            .field("fingerprint", &self.fingerprint())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_identities_are_distinct() {
        let first = Identity::generate().unwrap();
        let second = Identity::generate().unwrap();
        assert_ne!(first.public(), second.public());
        assert_ne!(first.fingerprint(), second.fingerprint());
    }

    #[test]
    fn an_identity_survives_storage() {
        let identity = Identity::generate().unwrap();
        let restored = Identity::from_private_hex(&identity.private_hex()).unwrap();
        assert_eq!(restored.public(), identity.public());
    }

    #[test]
    fn invalid_stored_keys_are_rejected() {
        assert_eq!(
            Identity::from_private_hex("").unwrap_err(),
            IdentityError::InvalidKey
        );
        assert_eq!(
            Identity::from_private_hex("zz").unwrap_err(),
            IdentityError::InvalidKey
        );
        let short = "ab".repeat(31);
        assert_eq!(
            Identity::from_private_hex(&short).unwrap_err(),
            IdentityError::InvalidKey
        );
    }

    #[test]
    fn debug_never_reveals_the_private_key() {
        let identity = Identity::generate().unwrap();
        let shown = format!("{identity:?}");
        assert!(!shown.contains(&identity.private_hex()));
        assert!(shown.contains("fingerprint"));
    }

    #[test]
    fn fingerprint_text_round_trips_and_is_forgiving() {
        let fingerprint = Identity::generate().unwrap().fingerprint();
        let shown = fingerprint.to_string();
        assert_eq!(shown.len(), 24);
        assert_eq!(shown.split(' ').count(), 5);
        assert_eq!(shown.parse::<Fingerprint>(), Ok(fingerprint));
        assert_eq!(shown.to_lowercase().parse::<Fingerprint>(), Ok(fingerprint));
        assert_eq!(
            shown.replace(' ', "-").parse::<Fingerprint>(),
            Ok(fingerprint)
        );
        assert_eq!(
            shown.replace(' ', "").parse::<Fingerprint>(),
            Ok(fingerprint)
        );
        assert!("1234".parse::<Fingerprint>().is_err());
        assert!(format!("{shown}0").parse::<Fingerprint>().is_err());
    }

    #[test]
    fn the_fingerprint_depends_on_the_whole_key() {
        let base = [7u8; KEY_LEN];
        let reference = PublicKey::from_bytes(base).fingerprint();
        for position in 0..KEY_LEN {
            let mut changed = base;
            changed[position] ^= 1;
            assert_ne!(PublicKey::from_bytes(changed).fingerprint(), reference);
        }
    }

    #[test]
    fn public_keys_round_trip_through_hex() {
        let key = Identity::generate().unwrap().public();
        assert_eq!(PublicKey::from_hex(&key.to_hex()), Some(key));
        assert_eq!(PublicKey::from_hex("nope"), None);
    }
}
