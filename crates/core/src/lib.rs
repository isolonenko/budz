//! budz core: networking and state, with no UI.
//!
//! M1 scope: identity, persistent spaces and rooms, signed events stored in SQLite
//! and pulled from peers on reconnect. Membership and encryption come in M1.5.

mod identity;
mod model;
mod node;
pub mod service;
mod store;
mod ticket;

pub use identity::{Identity, Profile};
pub use iroh::{EndpointId, RelayUrl};
pub use model::{ChatMessage, CoreEvent, Member, Room, RoomKind, SpaceId, SpaceInfo};
pub use node::{Node, NodeConfig, Space};
pub use ticket::SpaceTicket;
