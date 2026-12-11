//! budz core: networking and state, with no UI.
//!
//! M0 scope: identity, one gossip topic per space, signed chat messages,
//! and invite tickets. Persistence, membership and encryption come in M1/M1.5.

mod identity;
mod node;
mod ticket;

pub use identity::Identity;
pub use iroh::{EndpointId, RelayUrl};
pub use node::{CoreEvent, Node, NodeConfig, Space};
pub use ticket::SpaceTicket;
