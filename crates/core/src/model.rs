//! Plain data handed to the UI.

pub use budz_proto::{FileRef, Role, RoomKind, Status, VoiceState};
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
    /// For a direct-message space: the other person.
    pub dm: Option<EndpointId>,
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
    /// An attached file (the text is its caption).
    pub file: Option<FileRef>,
    /// The author changed the text after sending.
    pub edited: bool,
    /// The message this one answers.
    pub reply_to: Option<ReplyPreview>,
    /// Emoji reactions, in the order they were first used.
    pub reactions: Vec<Reaction>,
}

/// A short look at the message being replied to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyPreview {
    pub id: Ulid,
    /// `None` when we don't have the original (not synced yet, or deleted).
    pub author: Option<EndpointId>,
    pub author_name: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reaction {
    pub emoji: String,
    pub by: Vec<EndpointId>,
}

/// What an attachment really is, decided from its bytes on the receiving side
/// (never from the sender's name or MIME type).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Image,
    Pdf,
    Text,
    /// Anything else: never opened automatically.
    Other,
}

impl FileKind {
    /// Safe to hand to the system's default app (passive document types).
    pub fn opens_directly(self) -> bool {
        !matches!(self, FileKind::Other)
    }
}

/// An active member of a space.
#[derive(Debug, Clone)]
pub struct Member {
    pub id: EndpointId,
    pub name: String,
    pub hue: Option<u16>,
    pub role: Role,
}

/// The path we use to reach a peer.
#[derive(Debug, Clone)]
pub struct Link {
    pub peer: EndpointId,
    /// Direct UDP (true) or through a relay (false).
    pub direct: bool,
    pub rtt_ms: u32,
    /// Relay host when relayed.
    pub relay: Option<String>,
}

/// Something that happened, for the UI to render.
#[derive(Debug, Clone)]
// Messages dominate the size; events are moved through channels, not stored.
#[allow(clippy::large_enum_variant)]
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
    /// A message's text changed (the author edited it).
    MessageEdited {
        space: SpaceId,
        id: Ulid,
        text: String,
    },
    /// What a member is playing (only when they chose to share it).
    Activity {
        space: SpaceId,
        peer: EndpointId,
        game: Option<String>,
    },
    /// A member started (`on`) or stopped sharing their screen.
    ScreenShare {
        space: SpaceId,
        peer: EndpointId,
        room: String,
        on: bool,
    },
    /// A frame (JPEG) from the screen we're watching.
    ScreenFrame {
        peer: EndpointId,
        jpeg: Vec<u8>,
    },
    /// The screen we were watching ended or couldn't be reached.
    ScreenEnded {
        peer: EndpointId,
        reason: Option<String>,
    },
    /// A member opened a direct-message space with us; the service joins it.
    DmInvite {
        from: EndpointId,
        ticket: String,
    },
    /// Someone added or removed a reaction on a message.
    ReactionsChanged {
        space: SpaceId,
        id: Ulid,
        reactions: Vec<Reaction>,
    },
    /// A message was deleted by its author or an admin.
    MessageDeleted {
        space: SpaceId,
        id: Ulid,
    },
    /// An admin shared a new relay list for the space; it's in use already.
    SpaceRelays {
        space: SpaceId,
        relays: Vec<RelayUrl>,
    },
    /// A member's presence changed (heartbeats; offline after a timeout or on quit).
    Presence {
        space: SpaceId,
        peer: EndpointId,
        status: Status,
    },
    /// A member is typing in a room. Lasts a few seconds unless repeated.
    Typing {
        space: SpaceId,
        room: String,
        peer: EndpointId,
    },
    /// A member joined, left or changed state in a voice room (`None` = left voice).
    Voice {
        space: SpaceId,
        peer: EndpointId,
        state: Option<VoiceState>,
    },
    /// Live audio levels while we're in voice (~10 per second).
    VoiceLevels {
        transmitting: bool,
        input_db: f32,
        speaking: Vec<EndpointId>,
        /// Peers whose audio is arriving.
        receiving: Vec<EndpointId>,
    },
    /// Our voice session ended unexpectedly (e.g. no microphone).
    VoiceError {
        message: String,
    },
    /// How we currently reach each connected peer.
    Links {
        links: Vec<Link>,
    },
    /// Someone joined, left or was removed (or roles changed).
    MembersChanged {
        space: SpaceId,
        members: Vec<Member>,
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
