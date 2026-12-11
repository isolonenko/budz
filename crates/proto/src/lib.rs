//! Wire types shared by every budz peer.
//!
//! Everything broadcast in a space is a [`Payload`] wrapped in a [`Signed`]
//! envelope. Membership events are plaintext (so any peer, even one without keys,
//! can verify who belongs); everything people say is [`Sealed`] under the space
//! key of an epoch. Encoding is postcard; [`WIRE_VERSION`] is bumped on breaking changes.

use serde::{Deserialize, Serialize};
use ulid::Ulid;

/// Bumped whenever an incompatible change is made to the wire types.
pub const WIRE_VERSION: u8 = 3;

/// ALPN for pulling missed events from a member.
pub const SYNC_ALPN: &[u8] = b"budz/sync/2";
/// ALPN for redeeming an invite. The only protocol non-members may speak.
pub const JOIN_ALPN: &[u8] = b"budz/join/1";
/// ALPN for fetching an encrypted attachment by hash from a member.
pub const BLOB_ALPN: &[u8] = b"budz/blob/1";
/// ALPN for voice: a [`VoiceHello`] on a stream, then Opus in QUIC datagrams.
pub const VOICE_ALPN: &[u8] = b"budz/voice/1";
/// ALPN for watching a member's screen: a [`ScreenHello`], then length-prefixed JPEG frames.
pub const SCREEN_ALPN: &[u8] = b"budz/screen/1";

/// A message broadcast on a space's gossip topic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Payload {
    /// Stored and synced.
    Event(Event),
    /// Sealed [`PresenceInfo`]. Ephemeral heartbeat, also sent on change.
    Presence(Sealed),
    /// Sealed [`Signal`]. Ephemeral, never stored.
    Signal(Sealed),
}

/// Short-lived hints between members.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Signal {
    Typing {
        room: String,
    },
    /// Screen sharing started or stopped (repeated while sharing for late joiners).
    Screen {
        room: String,
        on: bool,
    },
    /// The game someone chose to share that they're playing, or `None` when
    /// they stop (repeated with presence while playing).
    Activity {
        game: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// Unique id; its timestamp orders the history and membership.
    pub id: Ulid,
    pub body: EventBody,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventBody {
    /// First event of a space. Valid only if `topic == blake3(owner || salt)`.
    Genesis {
        salt: [u8; 16],
        kem_pk: Vec<u8>,
    },
    /// An admin allows whoever holds the invite secret key to join.
    Invite {
        /// Public half of the invite keypair; the secret half is in the ticket.
        invite: [u8; 32],
        role: Role,
        expires_ms: u64,
        uses: u16,
        /// Epoch the bundled keys belong to; a key rotation invalidates the invite.
        epoch: u32,
        /// All space keys up to `epoch`, sealed under a key derived from the invite secret.
        keys: Vec<u8>,
    },
    RevokeInvite {
        invite: [u8; 32],
    },
    /// A newcomer adds themselves, proving possession of an invite secret.
    Join {
        invite: [u8; 32],
        /// Invite-key signature over `join_proof_message(topic, author)`.
        proof: Vec<u8>,
        /// X-Wing (ML-KEM-768 + X25519) encapsulation key for receiving space keys.
        kem_pk: Vec<u8>,
    },
    /// An admin removes a member, or a member leaves (`member == author`).
    Remove {
        member: [u8; 32],
    },
    /// A new space key, wrapped to each active member's `kem_pk`.
    Epoch {
        epoch: u32,
        keys: Vec<([u8; 32], Vec<u8>)>,
    },
    /// Sealed [`Content`].
    Content(Sealed),
}

/// Plaintext inside [`EventBody::Content`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Content {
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
    /// A file. Its bytes travel separately, encrypted with `file.key`.
    Attachment {
        room: String,
        caption: String,
        file: FileRef,
    },
    /// The relays this space should use (admins only; newest wins). Lets a space
    /// move to a new relay when one gets blocked, without new invites.
    Relays {
        urls: Vec<String>,
    },
    /// New text for one of the author's own messages (newest edit wins).
    Edit {
        target: Ulid,
        text: String,
    },
    /// Removes a message: the author's own, or anyone's if sent by an admin.
    Delete {
        target: Ulid,
    },
    /// A chat message answering another one.
    Reply {
        room: String,
        text: String,
        reply_to: Ulid,
    },
    /// An invite to a private two-person space, readable only by `to`: the
    /// ticket is encrypted to their X-Wing key.
    DmInvite {
        to: [u8; 32],
        wrapped: Vec<u8>,
    },
    /// Adds (`on`) or removes an emoji reaction; each person's newest toggle wins.
    React {
        target: Ulid,
        emoji: String,
        on: bool,
    },
}

/// Points at an encrypted blob: fetch it by `hash` (blake3 of the ciphertext),
/// decrypt with `key`. Only members who can read the message learn the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRef {
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub hash: [u8; 32],
    pub key: [u8; 32],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlobRequest {
    pub topic: [u8; 32],
    pub hash: [u8; 32],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum BlobResponse {
    Found(Vec<u8>),
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenceInfo {
    pub name: String,
    pub hue: u16,
    pub status: Status,
    /// The voice room we're in, if any.
    pub voice: Option<VoiceState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceState {
    pub room: String,
    pub muted: bool,
    pub deafened: bool,
}

/// First message on a screen-watching connection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenHello {
    pub topic: [u8; 32],
}

/// First message on a voice connection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceHello {
    pub topic: [u8; 32],
    pub room: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Online,
    Idle,
    /// Sent once when the app quits, so friends don't wait for a timeout.
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoomKind {
    Text,
    Voice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Role {
    Member,
    Admin,
    Owner,
}

/// XChaCha20-Poly1305 ciphertext under the space key of `epoch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sealed {
    pub epoch: u32,
    pub nonce: [u8; 24],
    pub ct: Vec<u8>,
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
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncRequest {
    pub topic: [u8; 32],
    pub have: Vec<Ulid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncResponse {
    /// Encoded [`Signed`] envelopes, each containing a [`Payload::Event`], in id order.
    pub events: Vec<Vec<u8>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JoinRequest {
    pub topic: [u8; 32],
    /// Signed [`EventBody::Join`] event.
    pub join: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum JoinResponse {
    /// Every event of the space, in id order.
    Accepted {
        events: Vec<Vec<u8>>,
    },
    Rejected {
        reason: String,
    },
}

/// Bytes the invite key signs in a [`EventBody::Join`].
pub fn join_proof_message(topic: &[u8; 32], newcomer: &[u8; 32]) -> Vec<u8> {
    [b"budz-join-v1".as_slice(), topic, newcomer].concat()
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
impl Wire for Content {}
impl Wire for ScreenHello {}
impl Wire for PresenceInfo {}
impl Wire for Signal {}
impl Wire for VoiceHello {}
impl Wire for FileRef {}
impl Wire for BlobRequest {}
impl Wire for BlobResponse {}
impl Wire for SyncRequest {}
impl Wire for SyncResponse {}
impl Wire for JoinRequest {}
impl Wire for JoinResponse {}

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
            body: EventBody::Remove { member: [3; 32] },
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
