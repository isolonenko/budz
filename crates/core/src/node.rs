use std::{
    collections::HashMap,
    net::SocketAddrV4,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use anyhow::Context;
use budz_proto::{
    Event, EventBody, Payload, RoomKind, SYNC_ALPN, Signed, SyncRequest, SyncResponse,
    WIRE_VERSION, Wire,
};
use futures_lite::StreamExt;
use iroh::{
    Endpoint, EndpointAddr, EndpointId, PublicKey, RelayConfig, RelayMap, RelayMode, RelayUrl,
    Signature, TransportAddr,
    address_lookup::memory::MemoryLookup,
    endpoint::{Connection, presets},
    protocol::{AcceptError, ProtocolHandler, Router},
};
use iroh_gossip::{
    ALPN as GOSSIP_ALPN, Event as GossipEvent, Gossip, GossipReceiver, GossipSender, TopicId,
};
use tokio::sync::mpsc;
use ulid::Ulid;

use crate::{
    Identity, SpaceTicket,
    model::{ChatMessage, CoreEvent, Member, Room, SpaceId, SpaceInfo},
    store::Store,
};

/// Max size of a sync request (ids we have) and response (events we lack).
const MAX_SYNC_REQUEST: usize = 8 << 20;
const MAX_SYNC_RESPONSE: usize = 64 << 20;
/// Peers dialed when re-joining a space after restart.
const REJOIN_PEERS: usize = 8;

pub struct NodeConfig {
    pub identity: Identity,
    pub name: String,
    /// Avatar hue 0–359 announced with the name.
    pub hue: u16,
    /// Relays to use, in addition to those stored with joined spaces.
    /// n0's public relays and discovery are never used.
    pub relays: Vec<RelayUrl>,
    /// UDP port to bind; 0 picks a random one.
    pub bind_port: u16,
    /// Where `budz.db` lives. `None` keeps everything in memory.
    pub data_dir: Option<PathBuf>,
}

struct Inner {
    endpoint: Endpoint,
    gossip: Gossip,
    lookup: MemoryLookup,
    identity: Identity,
    name: String,
    hue: u16,
    relays: Mutex<Vec<RelayUrl>>,
    store: Store,
    events: mpsc::Sender<CoreEvent>,
    spaces: Mutex<HashMap<SpaceId, Space>>,
}

/// A running budz peer: one iroh endpoint shared by all spaces.
pub struct Node {
    inner: Arc<Inner>,
    router: Router,
}

impl Node {
    pub async fn spawn(cfg: NodeConfig) -> anyhow::Result<(Self, mpsc::Receiver<CoreEvent>)> {
        let store = match &cfg.data_dir {
            Some(dir) => Store::open(&dir.join("budz.db"))?,
            None => Store::in_memory()?,
        };
        let mut relays = cfg.relays.clone();
        for space in store.spaces()? {
            for r in space.relays {
                if !relays.contains(&r) {
                    relays.push(r);
                }
            }
        }

        let lookup = MemoryLookup::new();
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(cfg.identity.secret().clone())
            .address_lookup(lookup.clone())
            .relay_mode(RelayMode::Custom(
                relays.iter().cloned().collect::<RelayMap>(),
            ))
            .bind_addr(SocketAddrV4::new([0, 0, 0, 0].into(), cfg.bind_port))?
            .bind()
            .await
            .context("bind iroh endpoint")?;
        let gossip = Gossip::builder().spawn(endpoint.clone());
        let (events_tx, events_rx) = mpsc::channel(1024);
        let inner = Arc::new(Inner {
            endpoint: endpoint.clone(),
            gossip: gossip.clone(),
            lookup,
            identity: cfg.identity,
            name: cfg.name,
            hue: cfg.hue,
            relays: Mutex::new(relays),
            store,
            events: events_tx,
            spaces: Mutex::new(HashMap::new()),
        });
        let router = Router::builder(endpoint)
            .accept(GOSSIP_ALPN, gossip)
            .accept(SYNC_ALPN, SyncHandler(inner.clone()))
            .spawn();
        Ok((Self { inner, router }, events_rx))
    }

    pub fn id(&self) -> EndpointId {
        self.inner.endpoint.id()
    }

    pub fn name(&self) -> &str {
        &self.inner.name
    }

    /// Spaces stored on this device, joined or not.
    pub fn spaces(&self) -> anyhow::Result<Vec<SpaceInfo>> {
        self.inner.store.spaces()
    }

    pub fn rooms(&self, space: SpaceId) -> anyhow::Result<Vec<Room>> {
        self.inner.store.rooms(space)
    }

    pub fn history(
        &self,
        space: SpaceId,
        room: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<ChatMessage>> {
        self.inner.store.history(space, room, limit)
    }

    pub fn members(&self, space: SpaceId) -> anyhow::Result<Vec<Member>> {
        self.inner.store.members(space)
    }

    pub fn space(&self, id: SpaceId) -> Option<Space> {
        self.inner.spaces.lock().unwrap().get(&id).cloned()
    }

    /// Re-joins every stored space, dialing the peers seen most recently.
    pub async fn resume(&self) -> anyhow::Result<Vec<Space>> {
        let mut out = Vec::new();
        for info in self.inner.store.spaces()? {
            let peers = self.inner.store.recent_peers(info.id, REJOIN_PEERS)?;
            out.push(self.inner.clone().subscribe(info.id, peers).await?);
        }
        Ok(out)
    }

    /// Creates a space with default rooms `general` (text) and `lounge` (voice).
    pub async fn create_space(&self, name: &str) -> anyhow::Result<Space> {
        let topic = TopicId::from_bytes(rand::random());
        let relays = self.inner.relays.lock().unwrap().clone();
        self.inner.store.add_space(topic, &relays)?;
        let space = self.inner.clone().subscribe(topic, vec![]).await?;
        space.rename(name).await?;
        space.create_room("general", RoomKind::Text).await?;
        space.create_room("lounge", RoomKind::Voice).await?;
        Ok(space)
    }

    pub async fn join_space(&self, ticket: &SpaceTicket) -> anyhow::Result<Space> {
        for url in &ticket.relays {
            let is_new = {
                let mut relays = self.inner.relays.lock().unwrap();
                let new = !relays.contains(url);
                if new {
                    relays.push(url.clone());
                }
                new
            };
            if is_new {
                self.inner
                    .endpoint
                    .insert_relay(url.clone(), Arc::new(RelayConfig::from(url.clone())))
                    .await;
            }
        }
        self.inner.store.add_space(ticket.topic, &ticket.relays)?;
        let mut bootstrap = Vec::with_capacity(ticket.peers.len());
        for peer in &ticket.peers {
            bootstrap.push(peer.id);
            self.inner.lookup.add_endpoint_info(peer.clone());
        }
        self.inner.clone().subscribe(ticket.topic, bootstrap).await
    }

    pub async fn shutdown(self) -> anyhow::Result<()> {
        self.router.shutdown().await?;
        Ok(())
    }
}

impl Inner {
    async fn subscribe(
        self: Arc<Self>,
        topic: TopicId,
        bootstrap: Vec<EndpointId>,
    ) -> anyhow::Result<Space> {
        if let Some(space) = self.spaces.lock().unwrap().get(&topic) {
            return Ok(space.clone());
        }
        // Gossip never echoes our own Hello back, so record our name directly.
        self.store
            .set_name(topic, self.endpoint.id(), &self.name, Some(self.hue))?;
        // Make known peers dialable through our relays.
        let relays = self.relays.lock().unwrap().clone();
        for peer in &bootstrap {
            self.lookup.add_endpoint_info(EndpointAddr::from_parts(
                *peer,
                relays.iter().cloned().map(TransportAddr::Relay),
            ));
        }
        let (sender, receiver) = self.gossip.subscribe(topic, bootstrap).await?.split();
        let space = Space {
            topic,
            sender,
            inner: self.clone(),
        };
        self.spaces.lock().unwrap().insert(topic, space.clone());
        tokio::spawn(event_loop(receiver, space.clone()));
        Ok(space)
    }

    async fn emit(&self, event: CoreEvent) {
        // The UI may be gone during shutdown; nothing to do then.
        let _ = self.events.send(event).await;
    }

    /// Verifies, stores and announces a signed payload. Unknown events are emitted once.
    async fn ingest(&self, topic: TopicId, bytes: &[u8]) -> anyhow::Result<()> {
        let (author, payload) = verify(bytes)?;
        match payload {
            Payload::Hello { name } => self.named(topic, author, name, None).await?,
            Payload::Presence { name, hue } => {
                self.named(topic, author, name, Some(hue % 360)).await?
            }
            Payload::Event(Event { id, body }) => {
                if !self.store.insert_event(topic, author, id, &body, bytes)? {
                    return Ok(());
                }
                let event = match body {
                    EventBody::Chat { room, text } => {
                        let member = self.store.member(topic, author)?;
                        CoreEvent::Message {
                            space: topic,
                            message: ChatMessage {
                                id,
                                room,
                                author,
                                author_name: member.as_ref().map(|m| m.name.clone()),
                                author_hue: member.and_then(|m| m.hue),
                                text,
                            },
                        }
                    }
                    EventBody::CreateRoom { room, name, kind } => CoreEvent::RoomCreated {
                        space: topic,
                        room: Room {
                            id: room,
                            name,
                            kind,
                        },
                    },
                    EventBody::SpaceName { .. } => {
                        let name = self
                            .store
                            .spaces()?
                            .into_iter()
                            .find(|s| s.id == topic)
                            .map(|s| s.name)
                            .unwrap_or_default();
                        CoreEvent::SpaceRenamed { space: topic, name }
                    }
                };
                self.emit(event).await;
            }
        }
        Ok(())
    }

    async fn named(
        &self,
        topic: TopicId,
        peer: EndpointId,
        name: String,
        hue: Option<u16>,
    ) -> anyhow::Result<()> {
        if self.store.set_name(topic, peer, &name, hue)? {
            self.emit(CoreEvent::PeerNamed {
                space: topic,
                peer,
                name,
                hue,
            })
            .await;
        }
        Ok(())
    }

    fn sign(&self, payload: &Payload) -> Vec<u8> {
        let data = payload.encode();
        Signed {
            version: WIRE_VERSION,
            author: *self.identity.public().as_bytes(),
            signature: self.identity.sign(&data).to_bytes().to_vec(),
            data,
        }
        .encode()
    }

    /// Pulls the events of `topic` we're missing from `peer`.
    async fn sync_from(&self, topic: TopicId, peer: EndpointId) -> anyhow::Result<usize> {
        let conn = self
            .endpoint
            .connect(EndpointAddr::new(peer), SYNC_ALPN)
            .await?;
        let (mut send, mut recv) = conn.open_bi().await?;
        let request = SyncRequest {
            topic: *topic.as_bytes(),
            have: self.store.event_ids(topic)?,
        };
        send.write_all(&request.encode()).await?;
        send.finish()?;
        let response = SyncResponse::decode(&recv.read_to_end(MAX_SYNC_RESPONSE).await?)?;
        conn.close(0u32.into(), b"done");
        let count = response.events.len();
        for bytes in response.events {
            if let Err(e) = self.ingest(topic, &bytes).await {
                self.emit(CoreEvent::Rejected {
                    space: topic,
                    reason: e.to_string(),
                })
                .await;
            }
        }
        Ok(count)
    }
}

/// A joined space. Cheap to clone.
#[derive(Clone)]
pub struct Space {
    topic: TopicId,
    sender: GossipSender,
    inner: Arc<Inner>,
}

impl Space {
    pub fn id(&self) -> SpaceId {
        self.topic
    }

    /// A ticket others can use to join: our address plus a few recently seen members.
    pub fn ticket(&self) -> SpaceTicket {
        let relays = self.inner.relays.lock().unwrap().clone();
        // Include our relays explicitly: right after startup the endpoint may not
        // have connected to its home relay yet.
        let mut me_addr = self.inner.endpoint.addr();
        me_addr
            .addrs
            .extend(relays.iter().cloned().map(TransportAddr::Relay));
        let mut peers = vec![me_addr];
        let me = self.inner.endpoint.id();
        for peer in self
            .inner
            .store
            .recent_peers(self.topic, 3)
            .unwrap_or_default()
        {
            if peer != me {
                peers.push(EndpointAddr::from_parts(
                    peer,
                    relays.iter().cloned().map(TransportAddr::Relay),
                ));
            }
        }
        SpaceTicket {
            topic: self.topic,
            peers,
            relays,
        }
    }

    pub async fn send_chat(&self, room: &str, text: &str) -> anyhow::Result<Ulid> {
        self.publish(EventBody::Chat {
            room: room.to_owned(),
            text: text.to_owned(),
        })
        .await
    }

    pub async fn create_room(&self, name: &str, kind: RoomKind) -> anyhow::Result<String> {
        let room = Ulid::generate().to_string().to_lowercase();
        self.publish(EventBody::CreateRoom {
            room: room.clone(),
            name: name.to_owned(),
            kind,
        })
        .await?;
        Ok(room)
    }

    pub async fn rename(&self, name: &str) -> anyhow::Result<()> {
        self.publish(EventBody::SpaceName {
            name: name.to_owned(),
        })
        .await?;
        Ok(())
    }

    /// Stores the event locally (emitting it to our own UI) and broadcasts it.
    async fn publish(&self, body: EventBody) -> anyhow::Result<Ulid> {
        let id = Ulid::generate();
        let bytes = self.inner.sign(&Payload::Event(Event { id, body }));
        self.inner.ingest(self.topic, &bytes).await?;
        // With no neighbors this reaches nobody; peers get it later via sync.
        self.sender.broadcast(bytes.into()).await?;
        Ok(id)
    }

    async fn announce(&self) -> anyhow::Result<()> {
        let bytes = self.inner.sign(&Payload::Presence {
            name: self.inner.name.clone(),
            hue: self.inner.hue,
        });
        self.sender.broadcast(bytes.into()).await?;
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

async fn event_loop(mut rx: GossipReceiver, space: Space) {
    let inner = space.inner.clone();
    let topic = space.topic;
    if let Err(e) = space.announce().await {
        tracing::debug!("initial announce failed: {e}");
    }
    while let Some(event) = rx.next().await {
        match event {
            Ok(GossipEvent::NeighborUp(peer)) => {
                if let Err(e) = space.announce().await {
                    tracing::warn!("announce failed: {e}");
                }
                if let Err(e) = inner.store.touch_peer(topic, peer) {
                    tracing::warn!("touch_peer: {e}");
                }
                let sync_inner = inner.clone();
                tokio::spawn(async move {
                    match sync_inner.sync_from(topic, peer).await {
                        Ok(n) => tracing::debug!("synced {n} events from {}", peer.fmt_short()),
                        Err(e) => tracing::warn!("sync from {} failed: {e:#}", peer.fmt_short()),
                    }
                });
                inner.emit(CoreEvent::PeerUp { space: topic, peer }).await;
            }
            Ok(GossipEvent::NeighborDown(peer)) => {
                inner.emit(CoreEvent::PeerDown { space: topic, peer }).await;
            }
            Ok(GossipEvent::Lagged) => inner.emit(CoreEvent::Lagged { space: topic }).await,
            Ok(GossipEvent::Received(msg)) => {
                if let Err(e) = inner.ingest(topic, &msg.content).await {
                    inner
                        .emit(CoreEvent::Rejected {
                            space: topic,
                            reason: e.to_string(),
                        })
                        .await;
                }
            }
            Ok(other) => tracing::debug!("ignoring gossip event {other:?}"),
            Err(e) => {
                tracing::warn!("gossip stream for {topic} ended: {e}");
                break;
            }
        }
    }
}

/// Serves [`SyncRequest`]s for spaces we've joined.
struct SyncHandler(Arc<Inner>);

impl std::fmt::Debug for SyncHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SyncHandler")
    }
}

fn accept_err(e: impl std::fmt::Display) -> AcceptError {
    AcceptError::from_err(std::io::Error::other(e.to_string()))
}

impl ProtocolHandler for SyncHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let (mut send, mut recv) = connection.accept_bi().await?;
        let bytes = recv
            .read_to_end(MAX_SYNC_REQUEST)
            .await
            .map_err(accept_err)?;
        let request = SyncRequest::decode(&bytes).map_err(accept_err)?;
        let topic = TopicId::from_bytes(request.topic);
        // M1: anyone who knows a joined topic may sync. M1.5 checks membership.
        if !self.0.spaces.lock().unwrap().contains_key(&topic) {
            return Err(accept_err("sync requested for a space we haven't joined"));
        }
        let events = self
            .0
            .store
            .events_missing(topic, &request.have)
            .map_err(accept_err)?;
        send.write_all(&SyncResponse { events }.encode())
            .await
            .map_err(accept_err)?;
        send.finish()?;
        connection.closed().await;
        Ok(())
    }
}
