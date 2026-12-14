//! Machines the user has paired with.
//!
//! Pairing is confirmed once, by comparing fingerprints on both screens. After
//! that the peer's public key is trusted: favorites reconnect automatically at
//! startup without any manual check. A machine presenting a different key
//! under a trusted name is never trusted automatically.

use std::fmt;

use crate::identity::PublicKey;
use crate::wire::{WireError, validate_name};

/// A machine whose public key was confirmed by the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedPeer {
    /// The key confirmed during pairing.
    pub public_key: PublicKey,
    /// The name it had when it was paired.
    pub name: String,
}

/// What the trust store knows about a machine that is connecting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trust<'a> {
    /// The key was confirmed by the user.
    Trusted(&'a TrustedPeer),
    /// The key is unknown, but a trusted machine has the same name: it was
    /// reinstalled, or someone is impersonating it. Never connect automatically.
    KeyChanged(&'a TrustedPeer),
    /// Nothing is known about this machine: it has to be paired first.
    Unknown,
}

/// A saved trust list could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrustParseError {
    /// 1-based number of the offending line.
    pub line: usize,
}

impl fmt::Display for TrustParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid trusted machine on line {}", self.line)
    }
}

impl std::error::Error for TrustParseError {}

/// The list of trusted machines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustStore {
    peers: Vec<TrustedPeer>,
}

impl TrustStore {
    /// Creates an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// The trusted machines, in the order they were paired.
    pub fn peers(&self) -> &[TrustedPeer] {
        &self.peers
    }

    /// Trusts `public_key`. Pairing again an already trusted key renames it.
    pub fn trust(&mut self, public_key: PublicKey, name: &str) -> Result<(), WireError> {
        validate_name(name)?;
        match self
            .peers
            .iter_mut()
            .find(|peer| peer.public_key == public_key)
        {
            Some(existing) => existing.name = name.to_string(),
            None => self.peers.push(TrustedPeer {
                public_key,
                name: name.to_string(),
            }),
        }
        Ok(())
    }

    /// Stops trusting a key. Returns whether it was trusted.
    pub fn revoke(&mut self, public_key: &PublicKey) -> bool {
        let before = self.peers.len();
        self.peers.retain(|peer| &peer.public_key != public_key);
        self.peers.len() != before
    }

    /// Looks up a trusted machine by key.
    pub fn get(&self, public_key: &PublicKey) -> Option<&TrustedPeer> {
        self.peers
            .iter()
            .find(|peer| &peer.public_key == public_key)
    }

    /// Classifies a machine that presented `public_key` under `name`.
    pub fn classify(&self, public_key: &PublicKey, name: &str) -> Trust<'_> {
        if let Some(peer) = self.get(public_key) {
            return Trust::Trusted(peer);
        }
        match self
            .peers
            .iter()
            .find(|peer| peer.name.eq_ignore_ascii_case(name))
        {
            Some(peer) => Trust::KeyChanged(peer),
            None => Trust::Unknown,
        }
    }

    /// Serializes to one line per machine: 64 hexadecimal digits, a tab, the name.
    pub fn to_text(&self) -> String {
        self.peers
            .iter()
            .map(|peer| format!("{}\t{}\n", peer.public_key.to_hex(), peer.name))
            .collect()
    }

    /// Parses the form produced by [`Self::to_text`]. Blank lines are ignored.
    pub fn from_text(text: &str) -> Result<Self, TrustParseError> {
        let mut store = Self::new();
        for (index, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let error = TrustParseError { line: index + 1 };
            let (key, name) = line.split_once('\t').ok_or(error)?;
            let public_key = PublicKey::from_hex(key).ok_or(error)?;
            store.trust(public_key, name).map_err(|_| error)?;
        }
        Ok(store)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::Identity;

    fn key() -> PublicKey {
        Identity::generate().unwrap().public()
    }

    #[test]
    fn classifies_trusted_unknown_and_changed_keys() {
        let mut store = TrustStore::new();
        let (laptop, desktop, impostor) = (key(), key(), key());
        store.trust(laptop, "Laptop").unwrap();

        assert!(
            matches!(store.classify(&laptop, "Laptop"), Trust::Trusted(p) if p.name == "Laptop")
        );
        // A trusted key stays trusted even if the machine was renamed.
        assert!(matches!(
            store.classify(&laptop, "Renamed"),
            Trust::Trusted(_)
        ));
        assert_eq!(store.classify(&desktop, "Desktop"), Trust::Unknown);
        // Same name, other key: must not be trusted, whatever the case.
        assert!(
            matches!(store.classify(&impostor, "laptop"), Trust::KeyChanged(p) if p.public_key == laptop)
        );
    }

    #[test]
    fn trusting_twice_renames_instead_of_duplicating() {
        let mut store = TrustStore::new();
        let machine = key();
        store.trust(machine, "Old").unwrap();
        store.trust(machine, "New").unwrap();
        assert_eq!(store.peers().len(), 1);
        assert_eq!(store.get(&machine).unwrap().name, "New");
    }

    #[test]
    fn revoking_removes_trust() {
        let mut store = TrustStore::new();
        let machine = key();
        store.trust(machine, "PC").unwrap();
        assert!(store.revoke(&machine));
        assert!(!store.revoke(&machine));
        assert_eq!(store.classify(&machine, "PC"), Trust::Unknown);
    }

    #[test]
    fn invalid_names_are_not_stored() {
        let mut store = TrustStore::new();
        assert!(store.trust(key(), "").is_err());
        assert!(store.trust(key(), "bad\tname").is_err());
        assert!(store.peers().is_empty());
    }

    #[test]
    fn the_store_survives_a_round_trip_through_text() {
        let mut store = TrustStore::new();
        store.trust(key(), "Salon").unwrap();
        store.trust(key(), "Bureau — étage").unwrap();
        let restored = TrustStore::from_text(&store.to_text()).unwrap();
        assert_eq!(restored, store);
    }

    #[test]
    fn a_corrupted_file_is_reported_with_its_line() {
        let good = format!("{}\tPC\n", key().to_hex());
        assert_eq!(TrustStore::from_text(&good).unwrap().peers().len(), 1);
        for broken in [
            "nothex\tPC",
            "ab\tPC",
            &format!("{}PC", key().to_hex()),
            &format!("{}\t", key().to_hex()),
        ] {
            let text = format!("{good}{broken}\n");
            assert_eq!(
                TrustStore::from_text(&text),
                Err(TrustParseError { line: 2 }),
                "{broken}"
            );
        }
        assert!(TrustStore::from_text("\n\n").unwrap().peers().is_empty());
    }
}
