//! Plain data handed to the UI.

pub use budz_proto::RoomKind;
use iroh::{EndpointId, RelayUrl};
use iroh_gossip::TopicId;
use ulid::Ulid;

/// A space's id: its gossip topic.
pub type SpaceId = TopicId;

#[derive(Debug, Clone)]
pub struct SpaceInfo {
    pub id: SpaceId,
    pub name: String,
    pub relays: Vec<RelayUrl>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Room {
    pub id: String,
    pub name: String,
    pub kind: RoomKind,
}

#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub id: Ulid,
    pub room: String,
    pub author: EndpointId,
    pub author_name: Option<String>,
    pub author_hue: Option<u16>,
    pub text: String,
}

/// Someone who has announced themselves in a space.
#[derive(Debug, Clone)]
pub struct Member {
    pub id: EndpointId,
    pub name: String,
    pub hue: Option<u16>,
}

/// Something that happened, for the UI to render.
#[derive(Debug, Clone)]
pub enum CoreEvent {
    PeerUp {
        space: SpaceId,
        peer: EndpointId,
    },
    PeerDown {
        space: SpaceId,
        peer: EndpointId,
    },
    PeerNamed {
        space: SpaceId,
        peer: EndpointId,
        name: String,
        hue: Option<u16>,
    },
    /// A new message, live or from sync. Sync can deliver old messages: sort by `id`.
    Message {
        space: SpaceId,
        message: ChatMessage,
    },
    RoomCreated {
        space: SpaceId,
        room: Room,
    },
    SpaceRenamed {
        space: SpaceId,
        name: String,
    },
    /// We fell behind on gossip; the next sync fills the gap.
    Lagged {
        space: SpaceId,
    },
    /// An invalid message was dropped.
    Rejected {
        space: SpaceId,
        reason: String,
    },
}
