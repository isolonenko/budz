use std::{collections::HashMap, net::SocketAddrV4, time::Duration};

use anyhow::Context;
use budz_proto::{Payload, Signed, WIRE_VERSION};
use futures_lite::StreamExt;
use iroh::{
    Endpoint, EndpointId, PublicKey, RelayMap, RelayMode, RelayUrl, Signature,
    address_lookup::memory::MemoryLookup, endpoint::presets, protocol::Router,
};
use iroh_gossip::{ALPN as GOSSIP_ALPN, Event, Gossip, GossipReceiver, GossipSender, TopicId};
use tokio::sync::mpsc;
use ulid::Ulid;

use crate::{Identity, SpaceTicket};

/// How long to wait for a home relay before giving up on printing relay addresses.
const ONLINE_TIMEOUT: Duration = Duration::from_secs(10);

pub struct NodeConfig {
    pub identity: Identity,
    pub name: String,
    /// Relays this node may use. Empty = direct connections only (LAN / public IPs).
    /// n0's public relays and discovery are never used.
    pub relays: Vec<RelayUrl>,
    /// UDP port to bind; 0 picks a random one.
    pub bind_port: u16,
}

/// Something that happened in a space, for the UI to render.
#[derive(Debug, Clone)]
pub enum CoreEvent {
    PeerUp(EndpointId),
    PeerDown(EndpointId),
    PeerNamed {
        peer: EndpointId,
        name: String,
    },
    Chat {
        from: EndpointId,
        name: Option<String>,
        room: String,
        id: Ulid,
        text: String,
    },
    /// We fell behind and missed some messages.
    Lagged,
    /// A message that failed to decode or verify. Dropped, reported for debugging.
    Rejected {
        reason: String,
    },
}

/// A running budz peer: one iroh endpoint shared by all spaces.
pub struct Node {
    endpoint: Endpoint,
    gossip: Gossip,
    router: Router,
    lookup: MemoryLookup,
    identity: Identity,
    name: String,
    relays: Vec<RelayUrl>,
}

impl Node {
    pub async fn spawn(cfg: NodeConfig) -> anyhow::Result<Self> {
        let relay_mode = if cfg.relays.is_empty() {
            RelayMode::Disabled
        } else {
            RelayMode::Custom(cfg.relays.iter().cloned().collect::<RelayMap>())
        };
        let lookup = MemoryLookup::new();
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(cfg.identity.secret().clone())
            .address_lookup(lookup.clone())
            .relay_mode(relay_mode)
            .bind_addr(SocketAddrV4::new([0, 0, 0, 0].into(), cfg.bind_port))?
            .bind()
            .await
            .context("bind iroh endpoint")?;

        if !cfg.relays.is_empty()
            && tokio::time::timeout(ONLINE_TIMEOUT, endpoint.online())
                .await
                .is_err()
        {
            tracing::warn!(
                "no home relay after {ONLINE_TIMEOUT:?}; continuing with direct addresses only"
            );
        }

        let gossip = Gossip::builder().spawn(endpoint.clone());
        let router = Router::builder(endpoint.clone())
            .accept(GOSSIP_ALPN, gossip.clone())
            .spawn();

        Ok(Self {
            endpoint,
            gossip,
            router,
            lookup,
            identity: cfg.identity,
            name: cfg.name,
            relays: cfg.relays,
        })
    }

    pub fn id(&self) -> EndpointId {
        self.endpoint.id()
    }

    /// Creates a new space with a random topic.
    pub async fn create_space(&self) -> anyhow::Result<(Space, mpsc::Receiver<CoreEvent>)> {
        self.subscribe(TopicId::from_bytes(rand::random()), vec![])
            .await
    }

    /// Joins the space described by `ticket`.
    pub async fn join_space(
        &self,
        ticket: &SpaceTicket,
    ) -> anyhow::Result<(Space, mpsc::Receiver<CoreEvent>)> {
        let mut bootstrap = Vec::with_capacity(ticket.peers.len());
        for peer in &ticket.peers {
            bootstrap.push(peer.id);
            self.lookup.add_endpoint_info(peer.clone());
        }
        self.subscribe(ticket.topic, bootstrap).await
    }

    async fn subscribe(
        &self,
        topic: TopicId,
        bootstrap: Vec<EndpointId>,
    ) -> anyhow::Result<(Space, mpsc::Receiver<CoreEvent>)> {
        let (sender, receiver) = self.gossip.subscribe(topic, bootstrap).await?.split();
        let (events_tx, events_rx) = mpsc::channel(256);
        let space = Space {
            topic,
            sender,
            identity: self.identity.clone(),
            name: self.name.clone(),
            endpoint: self.endpoint.clone(),
            relays: self.relays.clone(),
        };
        tokio::spawn(event_loop(receiver, space.clone(), events_tx));
        Ok((space, events_rx))
    }

    pub async fn shutdown(self) -> anyhow::Result<()> {
        self.router.shutdown().await?;
        Ok(())
    }
}

/// A joined space. Cheap to clone.
#[derive(Clone)]
pub struct Space {
    topic: TopicId,
    sender: GossipSender,
    identity: Identity,
    name: String,
    endpoint: Endpoint,
    relays: Vec<RelayUrl>,
}

impl Space {
    /// A ticket others can use to join, with our current address as the entry point.
    pub fn ticket(&self) -> SpaceTicket {
        SpaceTicket {
            topic: self.topic,
            peers: vec![self.endpoint.addr()],
            relays: self.relays.clone(),
        }
    }

    pub async fn send_chat(&self, room: &str, text: &str) -> anyhow::Result<Ulid> {
        let id = Ulid::generate();
        self.broadcast(&Payload::Chat {
            room: room.to_owned(),
            id,
            text: text.to_owned(),
        })
        .await?;
        Ok(id)
    }

    async fn announce(&self) -> anyhow::Result<()> {
        self.broadcast(&Payload::Hello {
            name: self.name.clone(),
        })
        .await
    }

    async fn broadcast(&self, payload: &Payload) -> anyhow::Result<()> {
        let data = payload.encode();
        let signed = Signed {
            version: WIRE_VERSION,
            author: *self.identity.public().as_bytes(),
            signature: self.identity.sign(&data).to_bytes().to_vec(),
            data,
        };
        self.sender.broadcast(signed.encode().into()).await?;
        Ok(())
    }
}

fn verify(bytes: &[u8]) -> anyhow::Result<(EndpointId, Payload)> {
    let signed = Signed::decode(bytes)?;
    let author = PublicKey::from_bytes(&signed.author)?;
    let sig: [u8; 64] = signed
        .signature
        .as_slice()
        .try_into()
        .context("signature must be 64 bytes")?;
    author
        .verify(&signed.data, &Signature::from_bytes(&sig))
        .context("bad signature")?;
    Ok((author, Payload::decode(&signed.data)?))
}

async fn event_loop(mut rx: GossipReceiver, space: Space, tx: mpsc::Sender<CoreEvent>) {
    let mut names: HashMap<EndpointId, String> = HashMap::new();
    if let Err(e) = space.announce().await {
        tracing::debug!("initial announce failed (no neighbors yet?): {e}");
    }
    while let Some(event) = rx.next().await {
        let out = match event {
            Ok(Event::NeighborUp(peer)) => {
                // A newcomer missed our Hello; repeat it.
                if let Err(e) = space.announce().await {
                    tracing::warn!("announce failed: {e}");
                }
                CoreEvent::PeerUp(peer)
            }
            Ok(Event::NeighborDown(peer)) => CoreEvent::PeerDown(peer),
            Ok(Event::Lagged) => CoreEvent::Lagged,
            Ok(Event::Received(msg)) => match verify(&msg.content) {
                Ok((peer, Payload::Hello { name })) => {
                    if names.insert(peer, name.clone()).as_ref() == Some(&name) {
                        continue;
                    }
                    CoreEvent::PeerNamed { peer, name }
                }
                Ok((from, Payload::Chat { room, id, text })) => CoreEvent::Chat {
                    from,
                    name: names.get(&from).cloned(),
                    room,
                    id,
                    text,
                },
                Err(e) => CoreEvent::Rejected {
                    reason: e.to_string(),
                },
            },
            Ok(other) => {
                tracing::debug!("ignoring gossip event {other:?}");
                continue;
            }
            Err(e) => {
                tracing::warn!("gossip stream ended: {e}");
                break;
            }
        };
        if tx.send(out).await.is_err() {
            break; // UI dropped the receiver
        }
    }
}
