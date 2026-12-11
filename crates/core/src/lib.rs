//! budz core: networking and state, with no UI.
//!
//! Identity, spaces, signed membership, end-to-end encrypted content with
//! post-quantum key wrapping, local storage and catch-up sync.

pub mod backup;
mod crypto;
mod identity;
mod membership;
mod model;
mod node;
pub mod service;
mod store;
mod ticket;
pub use budz_update as update;

pub use budz_voice as voice;
pub use budz_voice::{InputMode, default_devices};
pub use identity::{Identity, Profile};
pub use iroh::{EndpointId, RelayUrl};
pub use model::{
    ChatMessage, CoreEvent, FileKind, FileRef, Link, Member, Reaction, ReplyPreview, Role, Room,
    RoomKind, SpaceId, SpaceInfo, Status, VoiceState,
};
pub use node::{INVITE_TTL, INVITE_USES, Node, NodeConfig, Space, pq_only_provider};
pub use ticket::SpaceTicket;
pub use ulid::Ulid;
