//! Wire types shared by every budz peer.
//!
//! Everything broadcast in a space is a [`Payload`] wrapped in a [`Signed`]
//! envelope. Persistent things are [`Event`]s with a ULID, so they can be stored,
//! deduplicated and re-synced to peers that missed them.
//! Encoding is postcard; [`WIRE_VERSION`] is bumped on breaking changes.

use serde::{Deserialize, Serialize};
use ulid::Ulid;

/// Bumped whenever an incompatible change is made to the wire types.
pub const WIRE_VERSION: u8 = 2;

/// ALPN for pulling missed events from a peer.
pub const SYNC_ALPN: &[u8] = b"budz/sync/1";

/// A message broadcast on a space's gossip topic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Payload {
    /// Announces the sender's display name. Ephemeral, re-sent to new neighbors.
    Hello { name: String },
    /// Something that is stored and synced.
    Event(Event),
    /// Display name plus avatar hue (0–359). Supersedes `Hello`, which is
    /// still decoded from older peers. Appended last to keep postcard indices stable.
    Presence { name: String, hue: u16 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// Unique id; its timestamp orders the history.
    pub id: Ulid,
    pub body: EventBody,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventBody {
    Chat {
        room: String,
        text: String,
    },
    CreateRoom {
        room: String,
        name: String,
        kind: RoomKind,
    },
    SpaceName {
        name: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoomKind {
    Text,
    Voice,
}

/// A payload signed by its author.
///
/// `author` and `signature` are raw ed25519 bytes; `budz-core` maps them to
/// iroh keys, which keeps this crate free of networking deps.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Signed {
    pub version: u8,
    pub author: [u8; 32],
    /// postcard-encoded [`Payload`].
    pub data: Vec<u8>,
    pub signature: Vec<u8>,
}

/// "Send me the events of `topic` that aren't in `have`."
///
/// Sending every id is fine at friend-group scale (10k messages ≈ 160 KB).
/// Replace with range-based set reconciliation if it ever matters.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncRequest {
    pub topic: [u8; 32],
    pub have: Vec<Ulid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncResponse {
    /// Encoded [`Signed`] envelopes, each containing a [`Payload::Event`].
    pub events: Vec<Vec<u8>>,
}

/// postcard encode/decode for the plain wire types.
pub trait Wire: Serialize + for<'de> Deserialize<'de> {
    fn encode(&self) -> Vec<u8> {
        postcard::to_stdvec(self).expect("postcard encoding into a Vec is infallible")
    }

    fn decode(bytes: &[u8]) -> anyhow::Result<Self> {
        Ok(postcard::from_bytes(bytes)?)
    }
}

impl Wire for Payload {}
impl Wire for SyncRequest {}
impl Wire for SyncResponse {}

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
        let p = Payload::Event(Event {
            id: Ulid::generate(),
            body: EventBody::Chat {
                room: "general".into(),
                text: "gg".into(),
            },
        });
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
