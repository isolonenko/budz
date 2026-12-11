//! Wire types shared by every budz peer.
//!
//! Everything sent over the network is a [`Payload`] wrapped in a [`Signed`]
//! envelope. Encoding is postcard; [`WIRE_VERSION`] is bumped on breaking changes.

use serde::{Deserialize, Serialize};
use ulid::Ulid;

/// Bumped whenever an incompatible change is made to [`Payload`].
pub const WIRE_VERSION: u8 = 1;

/// A message broadcast on a space's gossip topic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Payload {
    /// Announces the sender's display name. Re-sent when a new neighbor shows up.
    Hello { name: String },
    /// A chat message in a text room.
    Chat {
        room: String,
        id: Ulid,
        text: String,
    },
}

/// A payload signed by its author.
///
/// `author` and `signature` are raw ed25519 bytes; `budz-core` maps them to
/// iroh keys. Keeping them as bytes keeps this crate free of networking deps.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Signed {
    pub version: u8,
    pub author: [u8; 32],
    /// postcard-encoded [`Payload`].
    pub data: Vec<u8>,
    pub signature: Vec<u8>,
}

impl Payload {
    pub fn encode(&self) -> Vec<u8> {
        postcard::to_stdvec(self).expect("postcard encoding into a Vec is infallible")
    }

    pub fn decode(bytes: &[u8]) -> anyhow::Result<Self> {
        Ok(postcard::from_bytes(bytes)?)
    }
}

impl Signed {
    pub fn encode(&self) -> Vec<u8> {
        postcard::to_stdvec(self).expect("postcard encoding into a Vec is infallible")
    }

    pub fn decode(bytes: &[u8]) -> anyhow::Result<Self> {
        let signed: Self = postcard::from_bytes(bytes)?;
        anyhow::ensure!(
            signed.version == WIRE_VERSION,
            "unsupported wire version {} (expected {WIRE_VERSION})",
            signed.version
        );
        Ok(signed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_roundtrip() {
        let p = Payload::Chat {
            room: "general".into(),
            id: Ulid::generate(),
            text: "gg".into(),
        };
        assert_eq!(Payload::decode(&p.encode()).unwrap(), p);
    }

    #[test]
    fn rejects_unknown_version() {
        let s = Signed {
            version: WIRE_VERSION + 1,
            author: [0; 32],
            data: vec![],
            signature: vec![],
        };
        assert!(Signed::decode(&s.encode()).is_err());
    }
}
