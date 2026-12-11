use std::{
    collections::{BTreeMap, HashMap},
    net::SocketAddrV4,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, anyhow, bail, ensure};
use budz_proto::{
    BLOB_ALPN, BlobRequest, BlobResponse, Content, Event, EventBody, FileRef, JOIN_ALPN,
    JoinRequest, JoinResponse, Payload, PresenceInfo, Role, RoomKind, SYNC_ALPN, Sealed, Signal,
    Signed, Status, SyncRequest, SyncResponse, VOICE_ALPN, VoiceHello, VoiceState, WIRE_VERSION,
    Wire, join_proof_message,
};
use futures_lite::StreamExt;
use iroh::{
    Endpoint, EndpointAddr, EndpointId, PublicKey, RelayConfig, RelayMap, RelayMode, RelayUrl,
    SecretKey, Signature, TransportAddr,
    address_lookup::memory::MemoryLookup,
    endpoint::{AfterHandshakeOutcome, Connection, EndpointHooks, WeakConnectionHandle, presets},
    protocol::{AcceptError, ProtocolHandler, Router},
};
use iroh_gossip::{
    ALPN as GOSSIP_ALPN, Event as GossipEvent, Gossip, GossipReceiver, GossipSender, TopicId,
};
use tokio::sync::mpsc;
use ulid::Ulid;

use crate::{
    Identity, SpaceTicket,
    crypto::{self, MemberKem, SpaceKey},
    membership::Membership,
    model::{ChatMessage, CoreEvent, FileKind, Link, Member, Room, SpaceId, SpaceInfo},
    store::Store,
};

const MAX_SYNC_REQUEST: usize = 8 << 20;
const MAX_SYNC_RESPONSE: usize = 64 << 20;
/// Peers dialed when re-joining a space after restart.
const REJOIN_PEERS: usize = 8;
/// Defaults for new invites (SPEC: "Expires in 7 days · up to 10 uses").
pub const INVITE_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
pub const INVITE_USES: u16 = 10;

/// How often we report links; presence is announced every `ANNOUNCE_EVERY` ticks.
const TICK: Duration = Duration::from_secs(5);
const ANNOUNCE_EVERY: u32 = 4;
/// Someone silent this long is shown offline.
const PRESENCE_TIMEOUT: Duration = Duration::from_secs(65);

/// Largest attachment we send or accept.
pub const MAX_FILE_BYTES: u64 = 25 * 1024 * 1024;

/// The database file inside the profile directory.
pub(crate) const DB_FILE: &str = "budz-v3.db";

const MEMBERSHIP_KINDS: &[&str] = &["genesis", "invite", "revoke", "join", "remove", "epoch"];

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
    /// Where the database lives. `None` keeps everything in memory.
    pub data_dir: Option<PathBuf>,
}

/// Per-space state derived from the store.
#[derive(Default)]
struct SpaceRt {
    membership: Membership,
    keys: BTreeMap<u32, SpaceKey>,
}

struct Inner {
    endpoint: Endpoint,
    gossip: Gossip,
    lookup: MemoryLookup,
    identity: Identity,
    kem: MemberKem,
    local_key: [u8; 32],
    /// Display name and avatar hue; changeable at runtime (see [`Node::set_profile`]).
    name: Mutex<String>,
    hue: Mutex<u16>,
    relays: Mutex<Vec<RelayUrl>>,
    store: Store,
    events: mpsc::Sender<CoreEvent>,
    spaces: Mutex<HashMap<SpaceId, Space>>,
    rt: Mutex<HashMap<SpaceId, SpaceRt>>,
    /// Encrypted attachment blobs (`blobs/`) and decrypted copies for display (`files/`).
    files_dir: PathBuf,
    /// The game we're sharing that we play, if any.
    activity: Mutex<Option<String>>,
    /// Our ongoing screen share, if any.
    screen: Mutex<Option<screen::Sharing>>,
    /// The screen we're watching (the receiving task).
    watching: Mutex<Option<tokio::task::AbortHandle>>,
    /// Always-on members keep a copy of every attachment (see [`Node::keep_files`]).
    keep_files: std::sync::atomic::AtomicBool,
    /// Wakes the keep-files loop when a new attachment arrives.
    new_files: tokio::sync::Notify,
    /// Newest event timestamp seen per space (hybrid logical clock).
    clock: Mutex<HashMap<SpaceId, u64>>,
    /// Our own status, announced in heartbeats.
    status: Mutex<Status>,
    /// Weak self-reference, for spawning tasks from `&self` methods.
    this: std::sync::OnceLock<std::sync::Weak<Inner>>,
    voice: Mutex<Option<VoiceSession>>,
    /// Voice room of each member, per space (from presence).
    voice_states: Mutex<HashMap<(SpaceId, EndpointId), VoiceState>>,
    voice_mode: Mutex<budz_voice::InputMode>,
    /// Per-member playback gain and local mute, kept across voice sessions.
    peer_mixes: Mutex<HashMap<EndpointId, (f32, bool)>>,
    /// Echo cancellation, noise suppression (applied when joining voice).
    voice_processing: Mutex<(bool, bool)>,
    /// Last presence per (space, member).
    seen: Mutex<HashMap<(SpaceId, EndpointId), (std::time::Instant, Status)>>,
    /// Connections per peer, for path (direct/relay) and RTT reporting.
    conns: Arc<Mutex<HashMap<EndpointId, Vec<WeakConnectionHandle>>>>,
}

/// Records every connection so we can report how each peer is reached.
#[derive(Debug)]
struct LinkHook(Arc<Mutex<HashMap<EndpointId, Vec<WeakConnectionHandle>>>>);

impl EndpointHooks for LinkHook {
    async fn after_handshake(&self, conn: &Connection) -> AfterHandshakeOutcome {
        let mut map = self.0.lock().unwrap();
        let list = map.entry(conn.remote_id()).or_default();
        list.retain(|w| w.upgrade().is_some());
        list.push(conn.weak_handle());
        AfterHandshakeOutcome::Accept
    }
}

/// A running budz peer: one iroh endpoint shared by all spaces.
pub struct Node {
    inner: Arc<Inner>,
    router: Router,
}

/// TLS restricted to the hybrid post-quantum key exchange X25519MLKEM768.
///
/// iroh already prefers it; removing the classical groups makes a downgrade
/// impossible, so recorded traffic stays safe against future quantum attacks.
pub fn pq_only_provider() -> Arc<rustls::crypto::CryptoProvider> {
    let mut provider = (*iroh_relay::tls::default_provider()).clone();
    provider
        .kx_groups
        .retain(|g| g.name() == rustls::NamedGroup::X25519MLKEM768);
    assert!(
        !provider.kx_groups.is_empty(),
        "X25519MLKEM768 must be available"
    );
    Arc::new(provider)
}

impl Node {
    pub async fn spawn(cfg: NodeConfig) -> anyhow::Result<(Self, mpsc::Receiver<CoreEvent>)> {
        let store = match &cfg.data_dir {
            // v3: the encrypted format; earlier databases are left untouched.
            Some(dir) => Store::open(&dir.join(DB_FILE))?,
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
        let conns = Arc::new(Mutex::new(HashMap::new()));
        let endpoint = Endpoint::builder(presets::Minimal)
            .crypto_provider(pq_only_provider())
            .hooks(LinkHook(conns.clone()))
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
            kem: MemberKem::from_identity(&cfg.identity),
            local_key: crypto::local_key(&cfg.identity),
            identity: cfg.identity,
            name: Mutex::new(cfg.name),
            hue: Mutex::new(cfg.hue),
            relays: Mutex::new(relays),
            store,
            events: events_tx,
            spaces: Mutex::new(HashMap::new()),
            rt: Mutex::new(HashMap::new()),
            clock: Mutex::new(HashMap::new()),
            files_dir: cfg.data_dir.clone().unwrap_or_else(|| {
                std::env::temp_dir().join(format!("budz-{}", rand::random::<u64>()))
            }),
            status: Mutex::new(Status::Online),
            this: std::sync::OnceLock::new(),
            keep_files: std::sync::atomic::AtomicBool::new(false),
            screen: Mutex::new(None),
            activity: Mutex::new(None),
            watching: Mutex::new(None),
            new_files: tokio::sync::Notify::new(),
            voice: Mutex::new(None),
            voice_states: Mutex::new(HashMap::new()),
            voice_mode: Mutex::new(budz_voice::EngineConfig::default().mode),
            voice_processing: Mutex::new((true, true)),
            peer_mixes: Mutex::new(HashMap::new()),
            seen: Mutex::new(HashMap::new()),
            conns,
        });
        let _ = inner.this.set(Arc::downgrade(&inner));
        tokio::spawn(heartbeat(Arc::downgrade(&inner)));
        let router = Router::builder(endpoint)
            .accept(
                GOSSIP_ALPN,
                Gated {
                    inner: inner.clone(),
                    handler: gossip,
                },
            )
            .accept(
                SYNC_ALPN,
                Gated {
                    inner: inner.clone(),
                    handler: SyncHandler(inner.clone()),
                },
            )
            .accept(JOIN_ALPN, JoinHandler(inner.clone()))
            .accept(
                BLOB_ALPN,
                Gated {
                    inner: inner.clone(),
                    handler: BlobHandler(inner.clone()),
                },
            )
            .accept(
                budz_proto::SCREEN_ALPN,
                Gated {
                    inner: inner.clone(),
                    handler: screen::ScreenHandler(inner.clone()),
                },
            )
            .accept(
                VOICE_ALPN,
                Gated {
                    inner: inner.clone(),
                    handler: VoiceHandler(inner.clone()),
                },
            )
            .spawn();
        Ok((Self { inner, router }, events_rx))
    }

    pub fn id(&self) -> EndpointId {
        self.inner.endpoint.id()
    }

    pub fn name(&self) -> String {
        self.inner.name.lock().unwrap().clone()
    }

    /// Changes our display name and avatar hue everywhere: stored for each
    /// space and announced to members right away.
    pub async fn set_profile(&self, name: &str, hue: u16) -> anyhow::Result<()> {
        let name = name.trim();
        ensure!(!name.is_empty(), "name can't be empty");
        ensure!(
            name.chars().count() <= 32,
            "name is too long (32 characters max)"
        );
        let hue = hue % 360;
        *self.inner.name.lock().unwrap() = name.to_owned();
        *self.inner.hue.lock().unwrap() = hue;
        let me = self.id();
        for info in self.inner.store.spaces()? {
            self.inner.store.set_name(info.id, me, name, Some(hue))?;
        }
        self.inner.announce_all().await;
        Ok(())
    }

    pub fn spaces(&self) -> anyhow::Result<Vec<SpaceInfo>> {
        self.inner.store.spaces()
    }

    pub fn rooms(&self, space: SpaceId) -> anyhow::Result<Vec<Room>> {
        self.inner.store.rooms(space)
    }

    pub fn members(&self, space: SpaceId) -> anyhow::Result<Vec<Member>> {
        self.inner.members(space)
    }

    pub fn my_role(&self, space: SpaceId) -> Option<Role> {
        let me = self.id();
        self.inner.rt.lock().unwrap().get(&space).and_then(|rt| {
            rt.membership
                .members
                .get(&me)
                .filter(|m| m.active())
                .map(|m| m.role)
        })
    }

    /// Recent messages of a room, from authors who were members when they wrote them.
    pub fn history(
        &self,
        space: SpaceId,
        room: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<ChatMessage>> {
        let messages = self.inner.store.history(space, room, limit)?;
        let rt = self.inner.rt.lock().unwrap();
        let Some(rt) = rt.get(&space) else {
            return Ok(vec![]);
        };
        Ok(messages
            .into_iter()
            .filter(|m| rt.membership.active_at(&m.author, m.id))
            .collect())
    }

    pub fn space(&self, id: SpaceId) -> Option<Space> {
        self.inner.spaces.lock().unwrap().get(&id).cloned()
    }

    /// Local full-text search over messages we can read, newest first.
    pub fn search(
        &self,
        space: Option<SpaceId>,
        query: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<(SpaceId, ChatMessage)>> {
        let query = query.trim();
        if query.chars().count() < 2 {
            return Ok(vec![]);
        }
        let mut out = Vec::new();
        for (topic, id, room, _) in self.inner.store.search(space, query, limit)? {
            // Reuse history's filtering and decoration for the one message.
            let found = self
                .history_around(topic, &room, id, 0)?
                .into_iter()
                .find(|m| m.id == id);
            if let Some(m) = found {
                out.push((topic, m));
            }
        }
        Ok(out)
    }

    /// History of a room reaching back to `id`, plus `before` older messages.
    pub fn history_around(
        &self,
        space: SpaceId,
        room: &str,
        id: Ulid,
        before: usize,
    ) -> anyhow::Result<Vec<ChatMessage>> {
        let n = self.inner.store.count_since(space, room, id)?;
        self.history(space, room, (n + before).min(20_000))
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

    /// Creates a space owned by us, with `#general` and a voice `lounge`.
    pub async fn create_space(&self, name: &str) -> anyhow::Result<Space> {
        let me = self.id();
        let salt: [u8; 16] = rand::random();
        let topic = TopicId::from_bytes(crypto::derive_topic(me.as_bytes(), &salt));
        let relays = self.inner.relays.lock().unwrap().clone();
        self.inner.store.add_space(topic, &relays)?;
        let space = self.inner.clone().subscribe(topic, vec![]).await?;
        space
            .publish(EventBody::Genesis {
                salt,
                kem_pk: self.inner.kem.public_bytes(),
            })
            .await?;
        let key = SpaceKey::generate();
        let wrapped = crypto::wrap_key(
            &self.inner.kem.public_bytes(),
            &key,
            &crypto::wrap_aad(topic.as_bytes(), me.as_bytes(), 0),
        )?;
        space
            .publish(EventBody::Epoch {
                epoch: 0,
                keys: vec![(*me.as_bytes(), wrapped)],
            })
            .await?;
        space.rename(name).await?;
        space.create_room("general", RoomKind::Text).await?;
        space.create_room("lounge", RoomKind::Voice).await?;
        Ok(space)
    }

    /// Redeems an invite ticket: proves the invite secret to a member, receives the
    /// space's history and keys, then joins its gossip.
    pub async fn join_space(&self, ticket: &SpaceTicket) -> anyhow::Result<Space> {
        let topic = ticket.topic;
        if let Some(space) = self.space(topic) {
            return Ok(space);
        }
        let secret = ticket
            .invite
            .context("this ticket has no invite (it predates M1.5)")?;
        for url in &ticket.relays {
            self.inner.add_relay(url).await;
        }

        let me = self.id();
        let invite_key = SecretKey::from_bytes(&secret);
        let proof = invite_key.sign(&join_proof_message(topic.as_bytes(), me.as_bytes()));
        let join = self.inner.sign(&Payload::Event(Event {
            id: Ulid::generate(),
            body: EventBody::Join {
                invite: *invite_key.public().as_bytes(),
                proof: proof.to_bytes().to_vec(),
                kem_pk: self.inner.kem.public_bytes(),
            },
        }));

        let mut last_err = anyhow!("the ticket lists no peers");
        let mut accepted = None;
        for peer in &ticket.peers {
            self.inner.lookup.add_endpoint_info(peer.clone());
        }
        // A few rounds over the listed peers: first contact can fail while paths are set up.
        'rounds: for round in 0..3u64 {
            if round > 0 {
                tokio::time::sleep(Duration::from_millis(500 * round)).await;
            }
            for peer in &ticket.peers {
                match self.inner.request_join(peer.id, topic, &join).await {
                    Ok(events) => {
                        accepted = Some(events);
                        break 'rounds;
                    }
                    // A definitive rejection won't change on retry.
                    Err(e) if e.to_string().starts_with("invite rejected") => return Err(e),
                    Err(e) => {
                        tracing::warn!("join via {} failed: {e:#}", peer.id.fmt_short());
                        last_err = e;
                    }
                }
            }
        }
        let events = accepted.ok_or(last_err)?;

        self.inner.store.add_space(topic, &ticket.relays)?;
        self.inner.rt.lock().unwrap().entry(topic).or_default();
        for bytes in &events {
            if let Err(e) = self.inner.ingest(topic, bytes).await {
                tracing::debug!("join history: {e:#}");
            }
        }
        self.inner.ingest(topic, &join).await.ok();

        // Keys travel inside the invite, sealed under the invite secret.
        let bundle = {
            let rt = self.inner.rt.lock().unwrap();
            rt.get(&topic)
                .and_then(|rt| rt.membership.invites.get(invite_key.public().as_bytes()))
                .map(|inv| inv.keys.clone())
        }
        .context("invite not found in the space's history")?;
        for (epoch, key) in crypto::open_invite_keys(&secret, topic.as_bytes(), &bundle)? {
            self.inner.add_key(topic, epoch, key)?;
        }
        ensure!(
            self.inner
                .rt
                .lock()
                .unwrap()
                .get(&topic)
                .is_some_and(|rt| rt.membership.is_active(&me)),
            "the space did not accept our join"
        );
        self.inner.reprocess_sealed(topic).await?;

        let bootstrap: Vec<EndpointId> = ticket.peers.iter().map(|p| p.id).collect();
        let space = self.inner.clone().subscribe(topic, bootstrap).await?;
        space.announce().await.ok();
        Ok(space)
    }

    /// Marks us idle (no input for a while) or back online, and tells everyone.
    pub async fn set_idle(&self, idle: bool) {
        *self.inner.status.lock().unwrap() = if idle { Status::Idle } else { Status::Online };
        self.inner.announce_all().await;
    }

    /// A decrypted local copy of an attachment, fetching it from the author or
    /// other members if we don't have the blob yet.
    pub async fn open_file(
        &self,
        space: SpaceId,
        file: &FileRef,
        author: EndpointId,
    ) -> anyhow::Result<(PathBuf, FileKind)> {
        self.inner.open_file(space, file, author).await
    }

    /// Everything needed to restore this identity and its spaces elsewhere.
    pub fn backup(&self) -> anyhow::Result<crate::backup::Backup> {
        let mut spaces = Vec::new();
        for info in self.inner.store.spaces()? {
            let keys = self
                .inner
                .rt
                .lock()
                .unwrap()
                .get(&info.id)
                .map(|rt| rt.keys.iter().map(|(e, k)| (*e, k.0)).collect())
                .unwrap_or_default();
            // Peers to dial after a restore: recently seen first, then other members.
            let me = self.id();
            let mut peers: Vec<EndpointId> = self.inner.store.recent_peers(info.id, 8)?;
            if let Some(rt) = self.inner.rt.lock().unwrap().get(&info.id) {
                for (id, _) in rt.membership.active_members() {
                    if !peers.contains(id) {
                        peers.push(*id);
                    }
                }
            }
            let peers = peers
                .into_iter()
                .filter(|p| *p != me)
                .take(8)
                .map(|p| *p.as_bytes())
                .collect();
            spaces.push(crate::backup::SpaceBackup {
                topic: *info.id.as_bytes(),
                relays: info.relays.iter().map(|r| r.to_string()).collect(),
                keys,
                peers,
            });
        }
        Ok(crate::backup::Backup {
            secret: self.inner.identity.secret().to_bytes(),
            name: self.inner.name.lock().unwrap().clone(),
            hue: *self.inner.hue.lock().unwrap(),
            spaces,
        })
    }

    // ── voice ──

    /// Joins a voice room: starts the audio engine and connects to the others in it.
    pub async fn join_voice(&self, space: SpaceId, room: &str) -> anyhow::Result<()> {
        self.leave_voice().await;
        ensure!(self.my_role(space).is_some(), "not a member of this space");
        let mode = *self.inner.voice_mode.lock().unwrap();
        let (echo_cancellation, noise_suppression) = *self.inner.voice_processing.lock().unwrap();
        let (engine, packets) = tokio::task::spawn_blocking(move || {
            budz_voice::Engine::start(budz_voice::EngineConfig {
                mode,
                echo_cancellation,
                noise_suppression,
            })
        })
        .await??;
        for (peer, (gain, muted)) in self.inner.peer_mixes.lock().unwrap().iter() {
            engine.set_peer_mix(*peer.as_bytes(), *gain, *muted);
        }
        let engine = Arc::new(engine);
        let conns: Arc<Mutex<HashMap<EndpointId, Connection>>> = Arc::default();
        // Fan our packets out to every voice connection. Ends when the engine stops.
        let out = conns.clone();
        std::thread::Builder::new()
            .name("budz-voice-send".into())
            .spawn(move || {
                for packet in packets {
                    let bytes = bytes::Bytes::from(packet);
                    for conn in out.lock().unwrap().values() {
                        let _ = conn.send_datagram(bytes.clone());
                    }
                }
            })?;
        tokio::spawn(voice_levels(
            Arc::downgrade(&self.inner),
            Arc::downgrade(&engine),
        ));
        *self.inner.voice.lock().unwrap() = Some(VoiceSession {
            space,
            room: room.to_owned(),
            engine,
            conns,
            muted: false,
            deafened: false,
        });
        self.inner.announce_all().await;
        self.inner.connect_voice_peers();
        Ok(())
    }

    pub async fn leave_voice(&self) {
        let Some(session) = self.inner.voice.lock().unwrap().take() else {
            return;
        };
        for conn in session.conns.lock().unwrap().values() {
            conn.close(0u32.into(), b"left voice");
        }
        // Stopping joins the audio threads.
        let engine = session.engine;
        let _ = tokio::task::spawn_blocking(move || drop(engine)).await;
        self.inner.announce_all().await;
    }

    pub async fn set_voice_flags(&self, muted: bool, deafened: bool) {
        if let Some(s) = self.inner.voice.lock().unwrap().as_mut() {
            s.muted = muted;
            s.deafened = deafened;
            s.engine.set_muted(muted);
            s.engine.set_deafened(deafened);
        }
        self.inner.announce_all().await;
    }

    /// How loud `peer` plays for us (0.0–2.0) and whether we've muted them locally.
    pub fn set_peer_mix(&self, peer: EndpointId, gain: f32, muted: bool) {
        self.inner
            .peer_mixes
            .lock()
            .unwrap()
            .insert(peer, (gain, muted));
        if let Some(s) = self.inner.voice.lock().unwrap().as_ref() {
            s.engine.set_peer_mix(*peer.as_bytes(), gain, muted);
        }
    }

    /// Opens (or reuses) a private two-person space with `peer`, a member of
    /// `via`. The invite travels through `via`, encrypted to the peer's key.
    pub async fn start_dm(&self, via: SpaceId, peer: EndpointId) -> anyhow::Result<SpaceId> {
        if let Some(existing) = self
            .inner
            .store
            .spaces()?
            .into_iter()
            .find(|s| s.dm == Some(peer))
        {
            return Ok(existing.id);
        }
        let kem_pk = self
            .inner
            .rt
            .lock()
            .unwrap()
            .get(&via)
            .and_then(|rt| {
                rt.membership
                    .members
                    .get(&peer)
                    .filter(|m| m.active())
                    .map(|m| m.kem_pk.clone())
            })
            .context("they're not an active member of that space")?;
        let space = self.create_space("Direct message").await?;
        let dm = space.id();
        self.inner.store.set_dm(dm, peer)?;
        let ticket = space.create_invite(Role::Member, INVITE_TTL, 1).await?;
        let wrapped = crypto::wrap_bytes(
            &kem_pk,
            ticket.to_string().as_bytes(),
            &dm_aad(via.as_bytes(), self.id().as_bytes(), peer.as_bytes()),
        )?;
        let via_space = self.space(via).context("unknown space")?;
        via_space
            .publish_content(Content::DmInvite {
                to: *peer.as_bytes(),
                wrapped,
            })
            .await?;
        Ok(dm)
    }

    /// Joins a DM space someone opened with us (from [`CoreEvent::DmInvite`]).
    pub async fn accept_dm(
        &self,
        from: EndpointId,
        ticket: &str,
    ) -> anyhow::Result<Option<SpaceId>> {
        let ticket: SpaceTicket = ticket.parse()?;
        if self
            .inner
            .store
            .spaces()?
            .iter()
            .any(|s| s.id == ticket.topic || s.dm == Some(from))
        {
            return Ok(None);
        }
        let space = self.join_space(&ticket).await?;
        // A DM must be the inviter's own space with just the two of us in it.
        let me = self.id();
        let genuine = self
            .inner
            .rt
            .lock()
            .unwrap()
            .get(&space.id())
            .is_some_and(|rt| {
                rt.membership.owner == Some(from)
                    && rt
                        .membership
                        .active_members()
                        .all(|(id, _)| *id == from || *id == me)
            });
        if !genuine {
            let _ = space.remove_member(me).await;
            anyhow::bail!("that direct message invite wasn't genuine");
        }
        self.inner.store.set_dm(space.id(), from)?;
        Ok(Some(space.id()))
    }

    /// Shares (or clears) what we're playing with every space.
    pub async fn set_activity(&self, game: Option<String>) {
        let game = game
            .map(|g| g.trim().chars().take(64).collect::<String>())
            .filter(|g| !g.is_empty());
        let changed = {
            let mut cur = self.inner.activity.lock().unwrap();
            let changed = *cur != game;
            *cur = game;
            changed
        };
        if changed {
            self.inner.announce_activity(true).await;
        }
    }

    /// Keep an encrypted copy of every attachment in every space, fetching new
    /// ones as they arrive and retrying missing ones every few minutes. Meant for
    /// an always-on member, so files stay available while everyone else is offline.
    /// Blobs stay encrypted on disk; nothing is decrypted.
    pub fn keep_files(&self) {
        use std::sync::atomic::Ordering;
        if self.inner.keep_files.swap(true, Ordering::SeqCst) {
            return;
        }
        let weak = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            loop {
                let Some(inner) = weak.upgrade() else { return };
                if let Err(e) = inner.fetch_missing_files().await {
                    tracing::warn!("keep files: {e:#}");
                }
                let wait = tokio::time::sleep(Duration::from_secs(300));
                tokio::select! {
                    _ = inner.new_files.notified() => {
                        // Let the author finish storing it before we ask.
                        drop(inner);
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                    _ = wait => {}
                }
            }
        });
    }

    /// Starts using a relay right away (also included in new tickets).
    pub async fn add_relay(&self, url: &RelayUrl) {
        self.inner.add_relay(url).await;
    }

    /// Stops using a relay right away and forgets it for every space.
    pub async fn remove_relay(&self, url: &RelayUrl) -> anyhow::Result<()> {
        self.inner.relays.lock().unwrap().retain(|r| r != url);
        self.inner.endpoint.remove_relay(url).await;
        for info in self.inner.store.spaces()? {
            if info.relays.contains(url) {
                let kept: Vec<RelayUrl> = info.relays.into_iter().filter(|r| r != url).collect();
                self.inner.store.add_space(info.id, &kept)?;
            }
        }
        Ok(())
    }

    /// Takes effect the next time we join voice.
    pub fn set_audio_processing(&self, echo_cancellation: bool, noise_suppression: bool) {
        *self.inner.voice_processing.lock().unwrap() = (echo_cancellation, noise_suppression);
    }

    pub fn set_ptt(&self, down: bool) {
        if let Some(s) = self.inner.voice.lock().unwrap().as_ref() {
            s.engine.set_ptt(down);
        }
    }

    pub fn set_input_mode(&self, mode: budz_voice::InputMode) {
        *self.inner.voice_mode.lock().unwrap() = mode;
        if let Some(s) = self.inner.voice.lock().unwrap().as_ref() {
            s.engine.set_mode(mode);
        }
    }

    pub async fn shutdown(self) -> anyhow::Result<()> {
        self.leave_voice().await;
        *self.inner.status.lock().unwrap() = Status::Offline;
        // Best effort: tell friends we're leaving instead of making them wait for the timeout.
        let _ = tokio::time::timeout(Duration::from_secs(1), self.inner.announce_all()).await;
        // broadcast() only hands the message to the gossip actor; give it a moment to send.
        tokio::time::sleep(Duration::from_millis(250)).await;
        self.router.shutdown().await?;
        Ok(())
    }
}

/// Periodic presence announcements, offline detection and link reports.
async fn heartbeat(inner: std::sync::Weak<Inner>) {
    let mut tick = tokio::time::interval(TICK);
    let mut n: u32 = 0;
    loop {
        tick.tick().await;
        let Some(inner) = inner.upgrade() else { return };
        if n.is_multiple_of(ANNOUNCE_EVERY) {
            inner.announce_all().await;
            inner.reannounce_screen().await;
            inner.announce_activity(false).await;
        }
        n = n.wrapping_add(1);
        let expired: Vec<(SpaceId, EndpointId)> = {
            let mut seen = inner.seen.lock().unwrap();
            seen.iter_mut()
                .filter(|(_, (at, status))| {
                    *status != Status::Offline && at.elapsed() > PRESENCE_TIMEOUT
                })
                .map(|(k, v)| {
                    v.1 = Status::Offline;
                    *k
                })
                .collect()
        };
        for (space, peer) in expired {
            // Silent peers also leave voice, which hangs up their connection.
            inner.update_voice_state(space, peer, None).await;
            inner
                .emit(CoreEvent::Presence {
                    space,
                    peer,
                    status: Status::Offline,
                })
                .await;
        }
        let links = inner.links();
        inner.emit(CoreEvent::Links { links }).await;
    }
}

impl Inner {
    async fn add_relay(&self, url: &RelayUrl) {
        let is_new = {
            let mut relays = self.relays.lock().unwrap();
            let new = !relays.contains(url);
            if new {
                relays.push(url.clone());
            }
            new
        };
        if is_new {
            self.endpoint
                .insert_relay(url.clone(), Arc::new(RelayConfig::from(url.clone())))
                .await;
        }
    }

    /// An event id that sorts after everything we've seen in this space, even if
    /// our clock is behind the sender's (hybrid logical clock). Keeps replies
    /// below the messages they answer when friends' clocks disagree.
    fn next_id(&self, topic: TopicId) -> Ulid {
        let mut clock = self.clock.lock().unwrap();
        let last = clock.entry(topic).or_insert(0);
        let ts = now_ms().max(*last + 1);
        *last = ts;
        Ulid::from_parts(ts, rand::random())
    }

    /// Advances the clock past an event we received. Timestamps far in the future
    /// (a wrong clock or a hostile peer) are ignored so they can't drag us along.
    fn observe(&self, topic: TopicId, id: Ulid) {
        let ts = id.timestamp_ms();
        if ts <= now_ms() + 5 * 60 * 1000 {
            let mut clock = self.clock.lock().unwrap();
            let last = clock.entry(topic).or_insert(0);
            *last = (*last).max(ts);
        }
    }

    fn me(&self) -> EndpointId {
        self.endpoint.id()
    }

    /// Whether `who` is an active member of any space we're in (connection gating).
    fn is_known_member(&self, who: &EndpointId) -> bool {
        let rt = self.rt.lock().unwrap();
        if rt.values().any(|rt| rt.membership.is_active(who)) {
            return true;
        }
        // A space restored from backup has keys but no membership history yet.
        // Until it syncs, let in the peers we saved for it, so they can bring it.
        rt.iter().any(|(topic, rt)| {
            rt.membership.owner.is_none()
                && self
                    .store
                    .recent_peers(*topic, REJOIN_PEERS)
                    .is_ok_and(|peers| peers.contains(who))
        })
    }

    fn load_rt(&self, topic: TopicId) -> anyhow::Result<()> {
        let mut keys = BTreeMap::new();
        for (epoch, sealed) in self.store.space_keys(topic)? {
            keys.insert(epoch, crypto::open_local(&self.local_key, &sealed)?);
        }
        let membership = self.fold_membership(topic)?;
        if let Some(newest) = self.store.event_ids(topic)?.into_iter().max() {
            self.observe(topic, newest);
        }
        self.rt
            .lock()
            .unwrap()
            .insert(topic, SpaceRt { membership, keys });
        self.unwrap_my_keys(topic)?;
        Ok(())
    }

    fn fold_membership(&self, topic: TopicId) -> anyhow::Result<Membership> {
        let mut events = Vec::new();
        for bytes in self.store.events_of_kinds(topic, MEMBERSHIP_KINDS)? {
            if let Ok((author, Payload::Event(ev))) = verify(&bytes) {
                events.push((ev.id, author, ev.body));
            }
        }
        Ok(Membership::fold(topic.as_bytes(), events))
    }

    /// Unwraps any space keys addressed to us that we don't hold yet. Returns whether any were new.
    fn unwrap_my_keys(&self, topic: TopicId) -> anyhow::Result<bool> {
        let me = self.me();
        let pending: Vec<(u32, Vec<u8>)> = {
            let rt = self.rt.lock().unwrap();
            let Some(rt) = rt.get(&topic) else {
                return Ok(false);
            };
            rt.membership
                .wrapped
                .iter()
                .filter(|(epoch, _)| !rt.keys.contains_key(epoch))
                .filter_map(|(epoch, per)| per.get(&me).map(|w| (*epoch, w.clone())))
                .collect()
        };
        let mut any = false;
        for (epoch, wrapped) in pending {
            let aad = crypto::wrap_aad(topic.as_bytes(), me.as_bytes(), epoch);
            match self.kem.unwrap_key(&wrapped, &aad) {
                Ok(key) => {
                    self.add_key(topic, epoch, key)?;
                    any = true;
                }
                Err(e) => tracing::warn!("cannot unwrap key for epoch {epoch}: {e:#}"),
            }
        }
        Ok(any)
    }

    fn add_key(&self, topic: TopicId, epoch: u32, key: SpaceKey) -> anyhow::Result<()> {
        self.store
            .put_space_key(topic, epoch, &crypto::seal_local(&self.local_key, &key))?;
        self.rt
            .lock()
            .unwrap()
            .entry(topic)
            .or_default()
            .keys
            .insert(epoch, key);
        Ok(())
    }

    fn current_key(&self, topic: TopicId) -> Option<(u32, SpaceKey)> {
        let rt = self.rt.lock().unwrap();
        let rt = rt.get(&topic)?;
        let epoch = rt.membership.epoch?;
        rt.keys.get(&epoch).map(|k| (epoch, *k))
    }

    fn members(&self, topic: TopicId) -> anyhow::Result<Vec<Member>> {
        let names: HashMap<EndpointId, crate::store::NameRecord> = self
            .store
            .members(topic)?
            .into_iter()
            .map(|m| (m.id, m))
            .collect();
        let rt = self.rt.lock().unwrap();
        let Some(rt) = rt.get(&topic) else {
            return Ok(vec![]);
        };
        let mut out: Vec<Member> = rt
            .membership
            .active_members()
            .map(|(id, state)| {
                let known = names.get(id);
                Member {
                    id: *id,
                    name: known
                        .map(|m| m.name.clone())
                        .unwrap_or_else(|| id.fmt_short().to_string()),
                    hue: known.and_then(|m| m.hue),
                    role: state.role,
                }
            })
            .collect();
        out.sort_by_key(|m| m.name.to_lowercase());
        Ok(out)
    }

    async fn subscribe(
        self: Arc<Self>,
        topic: TopicId,
        bootstrap: Vec<EndpointId>,
    ) -> anyhow::Result<Space> {
        if let Some(space) = self.spaces.lock().unwrap().get(&topic) {
            return Ok(space.clone());
        }
        self.load_rt(topic)?;
        self.store.set_name(
            topic,
            self.me(),
            &self.name.lock().unwrap().clone(),
            Some(*self.hue.lock().unwrap()),
        )?;
        // Make known peers dialable through our relays. Without relays there's no
        // address to add, and an empty entry could clobber a better one.
        let relays = self.relays.lock().unwrap().clone();
        if !relays.is_empty() {
            for peer in &bootstrap {
                self.lookup.add_endpoint_info(EndpointAddr::from_parts(
                    *peer,
                    relays.iter().cloned().map(TransportAddr::Relay),
                ));
            }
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

    /// Opens presence or a signal: only from active members, under a known epoch key.
    fn open_ephemeral(
        &self,
        topic: TopicId,
        author: EndpointId,
        sealed: &Sealed,
        kind: &[u8],
    ) -> anyhow::Result<Vec<u8>> {
        let key = {
            let rt = self.rt.lock().unwrap();
            let rt = rt.get(&topic).context("unknown space")?;
            ensure!(
                rt.membership.is_active(&author),
                "ephemeral message from a non-member"
            );
            *rt.keys
                .get(&sealed.epoch)
                .context("no key for this epoch")?
        };
        let aad = [
            crypto::aad(topic.as_bytes(), author.as_bytes(), None),
            kind.to_vec(),
        ]
        .concat();
        crypto::open(&key, sealed, &aad)
    }

    fn seal_ephemeral(&self, topic: TopicId, kind: &[u8], plain: &[u8]) -> Option<Vec<u8>> {
        let (epoch, key) = self.current_key(topic)?;
        let aad = [
            crypto::aad(topic.as_bytes(), self.me().as_bytes(), None),
            kind.to_vec(),
        ]
        .concat();
        let sealed = crypto::seal(&key, epoch, &aad, plain);
        let payload = if kind == b"presence" {
            Payload::Presence(sealed)
        } else {
            Payload::Signal(sealed)
        };
        Some(self.sign(&payload))
    }

    /// Signals our activity to every space; `force` also sends "stopped".
    async fn announce_activity(&self, force: bool) {
        let game = self.activity.lock().unwrap().clone();
        if game.is_none() && !force {
            return;
        }
        let signal = Signal::Activity { game }.encode();
        let spaces: Vec<(TopicId, GossipSender)> = self
            .spaces
            .lock()
            .unwrap()
            .iter()
            .map(|(t, s)| (*t, s.sender.clone()))
            .collect();
        for (topic, sender) in spaces {
            if let Some(bytes) = self.seal_ephemeral(topic, b"signal", &signal) {
                let _ = sender.broadcast(bytes.into()).await;
            }
        }
    }

    async fn announce_all(&self) {
        let spaces: Vec<Space> = self.spaces.lock().unwrap().values().cloned().collect();
        for space in spaces {
            if let Err(e) = space.announce().await {
                tracing::debug!("announce: {e}");
            }
        }
    }

    /// How each connected member is reached right now.
    fn links(&self) -> Vec<Link> {
        let peers: Vec<EndpointId> = {
            let rt = self.rt.lock().unwrap();
            let me = self.me();
            let mut v: Vec<EndpointId> = rt
                .values()
                .flat_map(|rt| rt.membership.active_members().map(|(id, _)| *id))
                .filter(|id| *id != me)
                .collect();
            v.sort();
            v.dedup();
            v
        };
        let conns = self.conns.lock().unwrap();
        let mut out = Vec::new();
        for peer in peers {
            let Some(list) = conns.get(&peer) else {
                continue;
            };
            let mut best: Option<Link> = None;
            for conn in list.iter().filter_map(WeakConnectionHandle::upgrade) {
                for path in conn.paths().iter().filter(|p| p.is_selected()) {
                    let link = Link {
                        peer,
                        direct: path.is_ip(),
                        rtt_ms: path.rtt().as_millis().min(u32::MAX as u128) as u32,
                        relay: match path.remote_addr() {
                            TransportAddr::Relay(url) => url.host_str().map(str::to_owned),
                            _ => None,
                        },
                    };
                    let better = best.as_ref().is_none_or(|b| {
                        (link.direct, std::cmp::Reverse(link.rtt_ms))
                            > (b.direct, std::cmp::Reverse(b.rtt_ms))
                    });
                    if better {
                        best = Some(link);
                    }
                }
            }
            out.extend(best);
        }
        out
    }

    fn try_open(
        &self,
        topic: TopicId,
        author: EndpointId,
        id: Ulid,
        sealed: &Sealed,
    ) -> Option<Content> {
        let key = *self
            .rt
            .lock()
            .unwrap()
            .get(&topic)?
            .keys
            .get(&sealed.epoch)?;
        let aad = crypto::aad(topic.as_bytes(), author.as_bytes(), Some(&id.to_bytes()));
        let plain = crypto::open(&key, sealed, &aad).ok()?;
        Content::decode(&plain).ok()
    }

    fn content_valid(&self, topic: TopicId, author: &EndpointId, id: Ulid, epoch: u32) -> bool {
        self.rt
            .lock()
            .unwrap()
            .get(&topic)
            .is_some_and(|rt| rt.membership.content_valid(author, id, epoch))
    }

    /// Verifies, stores and announces a signed payload. New things are emitted once.
    async fn ingest(&self, topic: TopicId, bytes: &[u8]) -> anyhow::Result<()> {
        let (author, payload) = verify(bytes)?;
        if let Payload::Event(ev) = &payload {
            self.observe(topic, ev.id);
        }
        // Nothing new is accepted from someone who has been removed, whatever
        // timestamp they put on it.
        let removed = self
            .rt
            .lock()
            .unwrap()
            .get(&topic)
            .is_some_and(|rt| rt.membership.is_removed(&author));
        ensure!(!removed, "event from a removed member");
        match payload {
            Payload::Presence(sealed) => {
                let plain = self.open_ephemeral(topic, author, &sealed, b"presence")?;
                let info = PresenceInfo::decode(&plain)?;
                let hue = info.hue % 360;
                if self.store.set_name(topic, author, &info.name, Some(hue))? {
                    self.emit(CoreEvent::PeerNamed {
                        space: topic,
                        peer: author,
                        name: info.name,
                        hue: Some(hue),
                    })
                    .await;
                }
                if author != self.me() {
                    let previous = self
                        .seen
                        .lock()
                        .unwrap()
                        .insert((topic, author), (std::time::Instant::now(), info.status))
                        .map(|(_, s)| s);
                    if previous != Some(info.status) {
                        self.emit(CoreEvent::Presence {
                            space: topic,
                            peer: author,
                            status: info.status,
                        })
                        .await;
                    }
                    let voice = info.voice.filter(|_| info.status != Status::Offline);
                    self.update_voice_state(topic, author, voice).await;
                }
            }
            Payload::Signal(sealed) => {
                let plain = self.open_ephemeral(topic, author, &sealed, b"signal")?;
                match Signal::decode(&plain)? {
                    Signal::Typing { room } => {
                        self.emit(CoreEvent::Typing {
                            space: topic,
                            room,
                            peer: author,
                        })
                        .await;
                    }
                    Signal::Activity { game } => {
                        let game = game
                            .filter(|g| !g.trim().is_empty())
                            .map(|g| g.chars().take(64).collect());
                        self.emit(CoreEvent::Activity {
                            space: topic,
                            peer: author,
                            game,
                        })
                        .await;
                    }
                    Signal::Screen { room, on } => {
                        self.emit(CoreEvent::ScreenShare {
                            space: topic,
                            peer: author,
                            room,
                            on,
                        })
                        .await;
                    }
                }
            }
            Payload::Event(Event {
                id,
                body: EventBody::Content(sealed),
            }) => {
                // Validate before storing anything: unknown or out-of-window
                // content is dropped (sync redelivers it once membership catches up).
                ensure!(
                    self.content_valid(topic, &author, id, sealed.epoch),
                    "content outside the author's membership or epoch"
                );
                let content = self
                    .try_open(topic, author, id, &sealed)
                    .filter(content_sane);
                let kind = if content.is_some() {
                    "content"
                } else {
                    "sealed"
                };
                if self
                    .store
                    .insert_event(topic, author, id, kind, content.as_ref(), bytes)?
                    && let Some(content) = content
                {
                    self.emit_content(topic, author, id, content).await?;
                }
            }
            Payload::Event(Event { id, body }) => {
                if self
                    .store
                    .insert_event(topic, author, id, kind_of(&body), None, bytes)?
                {
                    self.refresh_membership(topic).await?;
                }
            }
        }
        Ok(())
    }

    async fn refresh_membership(&self, topic: TopicId) -> anyhow::Result<()> {
        let membership = self.fold_membership(topic)?;
        // Hang up voice with anyone who is no longer a member.
        if let Some(s) = self
            .voice
            .lock()
            .unwrap()
            .as_ref()
            .filter(|s| s.space == topic)
        {
            s.conns.lock().unwrap().retain(|peer, conn| {
                let keep = membership.is_active(peer);
                if !keep {
                    conn.close(403u32.into(), b"removed");
                    s.engine.remove_peer(peer.as_bytes());
                }
                keep
            });
        }
        self.rt.lock().unwrap().entry(topic).or_default().membership = membership;
        if self.unwrap_my_keys(topic)? {
            self.reprocess_sealed(topic).await?;
        }
        let members = self.members(topic)?;
        self.emit(CoreEvent::MembersChanged {
            space: topic,
            members,
        })
        .await;
        Ok(())
    }

    /// Decrypts stored content that arrived before we had its key.
    async fn reprocess_sealed(&self, topic: TopicId) -> anyhow::Result<()> {
        for bytes in self.store.events_of_kinds(topic, &["sealed"])? {
            let Ok((
                author,
                Payload::Event(Event {
                    id,
                    body: EventBody::Content(sealed),
                }),
            )) = verify(&bytes)
            else {
                continue;
            };
            if !self.content_valid(topic, &author, id, sealed.epoch) {
                continue;
            }
            if let Some(content) = self
                .try_open(topic, author, id, &sealed)
                .filter(content_sane)
            {
                self.store.set_content(topic, id, &content)?;
                self.emit_content(topic, author, id, content).await?;
            }
        }
        Ok(())
    }

    async fn emit_content(
        &self,
        topic: TopicId,
        author: EndpointId,
        id: Ulid,
        content: Content,
    ) -> anyhow::Result<()> {
        let event = match content {
            Content::Chat { room, text } => {
                match self.chat_message(topic, id, author, room, text, None, None)? {
                    Some(message) => CoreEvent::Message {
                        space: topic,
                        message,
                    },
                    None => return Ok(()),
                }
            }
            Content::Reply {
                room,
                text,
                reply_to,
            } => match self.chat_message(topic, id, author, room, text, None, Some(reply_to))? {
                Some(message) => CoreEvent::Message {
                    space: topic,
                    message,
                },
                None => return Ok(()),
            },
            Content::Attachment {
                room,
                caption,
                file,
            } => {
                self.new_files.notify_one();
                match self.chat_message(topic, id, author, room, caption, Some(file), None)? {
                    Some(message) => CoreEvent::Message {
                        space: topic,
                        message,
                    },
                    None => return Ok(()),
                }
            }
            Content::DmInvite { to, wrapped } => {
                let me = self.me();
                if to != *me.as_bytes() || author == me {
                    return Ok(());
                }
                // Only fresh invites: sync also replays old ones.
                if now_ms().saturating_sub(id.timestamp_ms()) > INVITE_TTL.as_millis() as u64 {
                    return Ok(());
                }
                let aad = dm_aad(topic.as_bytes(), author.as_bytes(), &to);
                let Ok(plain) = self.kem.unwrap_bytes(&wrapped, &aad) else {
                    return Ok(());
                };
                let Ok(ticket) = String::from_utf8(plain) else {
                    return Ok(());
                };
                CoreEvent::DmInvite {
                    from: author,
                    ticket,
                }
            }
            Content::React { target, .. } => CoreEvent::ReactionsChanged {
                space: topic,
                id: target,
                reactions: self.store.reactions(topic, target)?,
            },
            Content::CreateRoom { room, name, kind } => CoreEvent::RoomCreated {
                space: topic,
                room: Room {
                    id: room,
                    name,
                    kind,
                },
            },
            Content::SpaceName { .. } => {
                let name = self
                    .store
                    .spaces()?
                    .into_iter()
                    .find(|s| s.id == topic)
                    .map(|s| s.name)
                    .unwrap_or_default();
                CoreEvent::SpaceRenamed { space: topic, name }
            }
            Content::Edit { target, text } => {
                // Only the author's own messages, and only the newest edit counts.
                let own = matches!(
                    self.store.event_meta(topic, target)?,
                    Some((a, kind)) if a == author && kind == "chat"
                );
                let newest = self
                    .store
                    .latest_edit(topic, target, author)?
                    .is_some_and(|(newest, _)| newest == id);
                if !own || !newest || self.store.is_deleted(topic, target, author)? {
                    return Ok(());
                }
                CoreEvent::MessageEdited {
                    space: topic,
                    id: target,
                    text,
                }
            }
            Content::Delete { target } => {
                let admin = self
                    .rt
                    .lock()
                    .unwrap()
                    .get(&topic)
                    .is_some_and(|rt| rt.membership.is_admin(&author));
                if admin {
                    self.store.mark_admin_delete(topic, id)?;
                }
                match self.store.event_meta(topic, target)? {
                    Some((a, kind)) if kind == "chat" && (a == author || admin) => {
                        CoreEvent::MessageDeleted {
                            space: topic,
                            id: target,
                        }
                    }
                    _ => return Ok(()),
                }
            }
            Content::Relays { urls } => {
                // Admins only, and only the newest admin list counts (sync can
                // replay old ones). Non-admin lists are ignored when picking the
                // newest, so a member can't block updates with a future-dated one.
                let newest_admin_list = {
                    let lists = self.store.events_of_kind_desc(topic, "relays")?;
                    let rt = self.rt.lock().unwrap();
                    let membership = rt.get(&topic).map(|rt| &rt.membership);
                    lists
                        .into_iter()
                        .find(|(_, a)| membership.is_some_and(|m| m.is_admin(a)))
                        .map(|(id, _)| id)
                };
                if newest_admin_list != Some(id) {
                    return Ok(());
                }
                let relays = parse_shared_relays(&urls);
                if relays.is_empty() {
                    return Ok(());
                }
                for url in &relays {
                    self.add_relay(url).await;
                }
                self.store.add_space(topic, &relays)?;
                CoreEvent::SpaceRelays {
                    space: topic,
                    relays,
                }
            }
        };
        self.emit(event).await;
        Ok(())
    }

    /// A chat message as the UI should show it, or `None` if it was deleted.
    /// Sync can deliver an edit, delete or reaction before the message itself.
    #[allow(clippy::too_many_arguments)]
    fn chat_message(
        &self,
        topic: TopicId,
        id: Ulid,
        author: EndpointId,
        room: String,
        text: String,
        file: Option<FileRef>,
        reply_to: Option<Ulid>,
    ) -> anyhow::Result<Option<ChatMessage>> {
        if self.store.is_deleted(topic, id, author)? {
            return Ok(None);
        }
        let edit = self.store.latest_edit(topic, id, author)?;
        let member = self.store.member(topic, author)?;
        Ok(Some(ChatMessage {
            id,
            room,
            author,
            author_name: member.as_ref().map(|m| m.name.clone()),
            author_hue: member.and_then(|m| m.hue),
            edited: edit.is_some(),
            text: edit.map(|(_, t)| t).unwrap_or(text),
            file,
            reply_to: reply_to
                .map(|t| self.store.reply_preview(topic, t))
                .transpose()?,
            reactions: self.store.reactions(topic, id)?,
        }))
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

    async fn request_join(
        &self,
        peer: EndpointId,
        topic: TopicId,
        join: &[u8],
    ) -> anyhow::Result<Vec<Vec<u8>>> {
        let conn = self
            .endpoint
            .connect(EndpointAddr::new(peer), JOIN_ALPN)
            .await?;
        let (mut send, mut recv) = conn.open_bi().await?;
        send.write_all(
            &JoinRequest {
                topic: *topic.as_bytes(),
                join: join.to_vec(),
            }
            .encode(),
        )
        .await?;
        send.finish()?;
        let response = JoinResponse::decode(&recv.read_to_end(MAX_SYNC_RESPONSE).await?)?;
        conn.close(0u32.into(), b"done");
        match response {
            JoinResponse::Accepted { events } => Ok(events),
            JoinResponse::Rejected { reason } => bail!("invite rejected: {reason}"),
        }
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

fn kind_of(body: &EventBody) -> &'static str {
    match body {
        EventBody::Genesis { .. } => "genesis",
        EventBody::Invite { .. } => "invite",
        EventBody::RevokeInvite { .. } => "revoke",
        EventBody::Join { .. } => "join",
        EventBody::Remove { .. } => "remove",
        EventBody::Epoch { .. } => "epoch",
        EventBody::Content(_) => "sealed",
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

    fn ticket_with(&self, invite: [u8; 32]) -> SpaceTicket {
        let relays = self.inner.relays.lock().unwrap().clone();
        // Our relays explicitly: right after startup the endpoint may not have a home relay yet.
        let mut me_addr = self.inner.endpoint.addr();
        me_addr
            .addrs
            .extend(relays.iter().cloned().map(TransportAddr::Relay));
        let mut peers = vec![me_addr];
        let me = self.inner.me();
        let admins: Vec<EndpointId> = self
            .inner
            .rt
            .lock()
            .unwrap()
            .get(&self.topic)
            .map(|rt| {
                rt.membership
                    .active_members()
                    .filter(|(id, m)| **id != me && m.role >= Role::Admin)
                    .map(|(id, _)| *id)
                    .collect()
            })
            .unwrap_or_default();
        // Other admins and recently seen members can also redeem the invite.
        let recent = self
            .inner
            .store
            .recent_peers(self.topic, 3)
            .unwrap_or_default();
        for peer in admins
            .into_iter()
            .chain(recent)
            .filter(|p| *p != me)
            .take(3)
        {
            if !peers.iter().any(|a| a.id == peer) {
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
            invite: Some(invite),
        }
    }

    /// The newest invite of ours that still works, or a fresh one.
    pub async fn invite_ticket(&self) -> anyhow::Result<SpaceTicket> {
        let now = now_ms();
        for (invite, sealed) in self.inner.store.my_invites(self.topic)? {
            let usable = self
                .inner
                .rt
                .lock()
                .unwrap()
                .get(&self.topic)
                .is_some_and(|rt| {
                    rt.membership.invites.get(&invite).is_some_and(|inv| {
                        !inv.revoked
                            && inv.uses_left > 0
                            && inv.expires_ms > now
                            && Some(inv.epoch) == rt.membership.epoch
                    })
                });
            if usable {
                let secret = crypto::open_local(&self.inner.local_key, &sealed)?;
                return Ok(self.ticket_with(secret.0));
            }
        }
        self.create_invite(Role::Member, INVITE_TTL, INVITE_USES)
            .await
    }

    pub async fn create_invite(
        &self,
        role: Role,
        ttl: Duration,
        uses: u16,
    ) -> anyhow::Result<SpaceTicket> {
        let (epoch, keys) = {
            let rt = self.inner.rt.lock().unwrap();
            let rt = rt.get(&self.topic).context("unknown space")?;
            ensure!(
                rt.membership.is_admin(&self.inner.me()),
                "only admins can invite"
            );
            let epoch = rt.membership.epoch.context("space has no key yet")?;
            (
                epoch,
                rt.keys.iter().map(|(e, k)| (*e, *k)).collect::<Vec<_>>(),
            )
        };
        let invite_key = SecretKey::generate();
        let secret = invite_key.to_bytes();
        let invite = *invite_key.public().as_bytes();
        self.publish(EventBody::Invite {
            invite,
            role,
            expires_ms: now_ms() + ttl.as_millis() as u64,
            uses,
            epoch,
            keys: crypto::seal_invite_keys(&secret, self.topic.as_bytes(), &keys),
        })
        .await?;
        self.inner.store.put_my_invite(
            self.topic,
            &invite,
            &crypto::seal_local(&self.inner.local_key, &SpaceKey(secret)),
        )?;
        Ok(self.ticket_with(secret))
    }

    /// Revokes every invite we created and issues a new one.
    pub async fn renew_invite(&self) -> anyhow::Result<SpaceTicket> {
        for (invite, _) in self.inner.store.my_invites(self.topic)? {
            let live = self
                .inner
                .rt
                .lock()
                .unwrap()
                .get(&self.topic)
                .is_some_and(|rt| {
                    rt.membership
                        .invites
                        .get(&invite)
                        .is_some_and(|inv| !inv.revoked)
                });
            if live {
                self.publish(EventBody::RevokeInvite { invite }).await?;
            }
        }
        self.create_invite(Role::Member, INVITE_TTL, INVITE_USES)
            .await
    }

    /// Removes a member and rotates the space key so they can't read what follows.
    /// Owner only.
    pub async fn remove_member(&self, member: EndpointId) -> anyhow::Result<()> {
        ensure!(
            self.inner
                .rt
                .lock()
                .unwrap()
                .get(&self.topic)
                .is_some_and(|rt| rt.membership.is_owner(&self.inner.me())),
            "only the owner can remove members"
        );
        self.publish(EventBody::Remove {
            member: *member.as_bytes(),
        })
        .await?;
        let (epoch, recipients) = {
            let rt = self.inner.rt.lock().unwrap();
            let rt = rt.get(&self.topic).context("unknown space")?;
            ensure!(
                !rt.membership.is_active(&member),
                "removal was not accepted"
            );
            let next = rt.membership.epoch.map_or(0, |e| e + 1);
            let recipients: Vec<(EndpointId, Vec<u8>)> = rt
                .membership
                .active_members()
                .map(|(id, m)| (*id, m.kem_pk.clone()))
                .collect();
            (next, recipients)
        };
        let key = SpaceKey::generate();
        let mut keys = Vec::with_capacity(recipients.len());
        for (who, kem_pk) in recipients {
            let aad = crypto::wrap_aad(self.topic.as_bytes(), who.as_bytes(), epoch);
            keys.push((*who.as_bytes(), crypto::wrap_key(&kem_pk, &key, &aad)?));
        }
        self.publish(EventBody::Epoch { epoch, keys }).await?;
        Ok(())
    }

    pub async fn send_chat(&self, room: &str, text: &str) -> anyhow::Result<Ulid> {
        self.publish_content(Content::Chat {
            room: room.to_owned(),
            text: text.to_owned(),
        })
        .await
    }

    /// Encrypts a file, keeps the blob for others to fetch, and posts it.
    pub async fn send_file(
        &self,
        room: &str,
        path: &std::path::Path,
        caption: &str,
    ) -> anyhow::Result<Ulid> {
        let size = std::fs::metadata(path)?.len();
        ensure!(
            size <= MAX_FILE_BYTES,
            "files are limited to {} MB",
            MAX_FILE_BYTES >> 20
        );
        let bytes = tokio::fs::read(path).await?;
        let key: [u8; 32] = rand::random();
        let blob = crypto::seal_blob(&key, &bytes);
        let hash = *blake3::hash(&blob).as_bytes();
        self.inner.save_blob(&hash, &blob).await?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".into());
        let file = FileRef {
            mime: mime_for(&name).into(),
            name,
            size,
            hash,
            key,
        };
        // Our own copy is the plaintext we just read; cache it for display.
        self.inner.cache_file(&file, &bytes).await?;
        self.publish_content(Content::Attachment {
            room: room.to_owned(),
            caption: caption.to_owned(),
            file,
        })
        .await
    }

    pub async fn create_room(&self, name: &str, kind: RoomKind) -> anyhow::Result<String> {
        let room = Ulid::generate().to_string().to_lowercase();
        self.publish_content(Content::CreateRoom {
            room: room.clone(),
            name: name.to_owned(),
            kind,
        })
        .await?;
        Ok(room)
    }

    pub async fn reply(&self, room: &str, text: &str, reply_to: Ulid) -> anyhow::Result<()> {
        let text = text.trim();
        ensure!(!text.is_empty(), "message can't be empty");
        self.publish_content(Content::Reply {
            room: room.to_owned(),
            text: text.to_owned(),
            reply_to,
        })
        .await?;
        Ok(())
    }

    /// Adds or removes our reaction on a message.
    pub async fn react(&self, target: Ulid, emoji: &str, on: bool) -> anyhow::Result<()> {
        ensure!(valid_emoji(emoji), "not a reaction");
        self.publish_content(Content::React {
            target,
            emoji: emoji.to_owned(),
            on,
        })
        .await?;
        Ok(())
    }

    /// Replaces the text of one of our own messages.
    pub async fn edit_message(&self, target: Ulid, text: &str) -> anyhow::Result<()> {
        let text = text.trim();
        ensure!(!text.is_empty(), "message can't be empty");
        ensure!(
            matches!(self.inner.store.event_meta(self.topic, target)?,
                Some((a, kind)) if a == self.inner.me() && kind == "chat"),
            "you can only edit your own messages"
        );
        self.publish_content(Content::Edit {
            target,
            text: text.to_owned(),
        })
        .await?;
        Ok(())
    }

    /// Deletes one of our messages, or anyone's if we're an admin.
    pub async fn delete_message(&self, target: Ulid) -> anyhow::Result<()> {
        let me = self.inner.me();
        let admin = self
            .inner
            .rt
            .lock()
            .unwrap()
            .get(&self.topic)
            .is_some_and(|rt| rt.membership.is_admin(&me));
        ensure!(
            matches!(self.inner.store.event_meta(self.topic, target)?,
                Some((a, kind)) if kind == "chat" && (a == me || admin)),
            "you can only delete your own messages"
        );
        self.publish_content(Content::Delete { target }).await?;
        Ok(())
    }

    /// Tells every member to use these relays for this space (admins only).
    /// Use it to move the space off a blocked relay: members add the new ones
    /// right away and new invites carry them.
    pub async fn share_relays(&self, relays: &[RelayUrl]) -> anyhow::Result<()> {
        ensure!(
            self.inner
                .rt
                .lock()
                .unwrap()
                .get(&self.topic)
                .is_some_and(|rt| rt.membership.is_admin(&self.inner.me())),
            "only admins can change the space's relays"
        );
        let urls: Vec<String> = relays.iter().map(|r| r.to_string()).collect();
        ensure!(
            !parse_shared_relays(&urls).is_empty(),
            "add at least one https relay first"
        );
        self.publish_content(Content::Relays { urls }).await?;
        Ok(())
    }

    pub async fn rename(&self, name: &str) -> anyhow::Result<()> {
        self.publish_content(Content::SpaceName {
            name: name.to_owned(),
        })
        .await?;
        Ok(())
    }

    async fn publish_content(&self, content: Content) -> anyhow::Result<Ulid> {
        let (epoch, key) = self
            .inner
            .current_key(self.topic)
            .context("no space key yet; wait for a member to come online")?;
        let id = self.inner.next_id(self.topic);
        let aad = crypto::aad(
            self.topic.as_bytes(),
            self.inner.me().as_bytes(),
            Some(&id.to_bytes()),
        );
        let sealed = crypto::seal(&key, epoch, &aad, &content.encode());
        self.publish_with_id(id, EventBody::Content(sealed)).await
    }

    async fn publish(&self, body: EventBody) -> anyhow::Result<Ulid> {
        self.publish_with_id(self.inner.next_id(self.topic), body)
            .await
    }

    /// Stores the event locally (emitting it to our own UI) and broadcasts it.
    async fn publish_with_id(&self, id: Ulid, body: EventBody) -> anyhow::Result<Ulid> {
        let bytes = self.inner.sign(&Payload::Event(Event { id, body }));
        self.inner.ingest(self.topic, &bytes).await?;
        // With no neighbors this reaches nobody; members get it later via sync.
        self.sender.broadcast(bytes.into()).await?;
        Ok(id)
    }

    async fn announce(&self) -> anyhow::Result<()> {
        let voice = self
            .inner
            .voice
            .lock()
            .unwrap()
            .as_ref()
            .filter(|s| s.space == self.topic)
            .map(|s| VoiceState {
                room: s.room.clone(),
                muted: s.muted,
                deafened: s.deafened,
            });
        let info = PresenceInfo {
            name: self.inner.name.lock().unwrap().clone(),
            hue: *self.inner.hue.lock().unwrap(),
            status: *self.inner.status.lock().unwrap(),
            voice,
        };
        if let Some(bytes) = self
            .inner
            .seal_ephemeral(self.topic, b"presence", &info.encode())
        {
            self.sender.broadcast(bytes.into()).await?;
        }
        Ok(())
    }

    /// Tells others we're typing in `room`. The UI rate-limits this.
    pub async fn typing(&self, room: &str) -> anyhow::Result<()> {
        let signal = Signal::Typing {
            room: room.to_owned(),
        };
        if let Some(bytes) = self
            .inner
            .seal_ephemeral(self.topic, b"signal", &signal.encode())
        {
            self.sender.broadcast(bytes.into()).await?;
        }
        Ok(())
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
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

fn accept_err(e: impl std::fmt::Display) -> AcceptError {
    AcceptError::from_err(std::io::Error::other(e.to_string()))
}

/// Refuses connections from anyone who isn't an active member of a space we're in.
#[path = "screen.rs"]
mod screen;

struct Gated<H> {
    inner: Arc<Inner>,
    handler: H,
}

impl<H> std::fmt::Debug for Gated<H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Gated")
    }
}

impl<H: ProtocolHandler> ProtocolHandler for Gated<H> {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let remote = connection.remote_id();
        if !self.inner.is_known_member(&remote) {
            connection.close(403u32.into(), b"not a member");
            return Err(accept_err(format!(
                "refused non-member {}",
                remote.fmt_short()
            )));
        }
        self.handler.accept(connection).await
    }
}

/// Serves [`SyncRequest`]s to members of the requested space.
struct SyncHandler(Arc<Inner>);

impl std::fmt::Debug for SyncHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SyncHandler")
    }
}

impl ProtocolHandler for SyncHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let remote = connection.remote_id();
        let (mut send, mut recv) = connection.accept_bi().await?;
        let bytes = recv
            .read_to_end(MAX_SYNC_REQUEST)
            .await
            .map_err(accept_err)?;
        let request = SyncRequest::decode(&bytes).map_err(accept_err)?;
        let topic = TopicId::from_bytes(request.topic);
        let allowed = self
            .0
            .rt
            .lock()
            .unwrap()
            .get(&topic)
            .is_some_and(|rt| rt.membership.is_active(&remote));
        if !allowed {
            return Err(accept_err("sync requested by a non-member"));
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

/// Redeems invites. Open to everyone: the invite proof is the gate.
struct JoinHandler(Arc<Inner>);

impl std::fmt::Debug for JoinHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JoinHandler")
    }
}

impl JoinHandler {
    async fn handle(
        &self,
        remote: EndpointId,
        request: JoinRequest,
    ) -> anyhow::Result<Vec<Vec<u8>>> {
        let topic = TopicId::from_bytes(request.topic);
        let space = self
            .0
            .spaces
            .lock()
            .unwrap()
            .get(&topic)
            .cloned()
            .context("unknown space")?;
        let (author, payload) = verify(&request.join)?;
        ensure!(author == remote, "join must come from its author");
        let Payload::Event(Event { id, body }) = payload else {
            bail!("not a join event");
        };
        let EventBody::Join { invite, .. } = &body else {
            bail!("not a join event");
        };
        {
            let rt = self.0.rt.lock().unwrap();
            let rt = rt.get(&topic).context("unknown space")?;
            let inv = rt
                .membership
                .invites
                .get(invite)
                .context("unknown invite")?;
            ensure!(inv.expires_ms > now_ms(), "invite expired");
            // Dry run against current state.
            rt.membership
                .clone()
                .apply(topic.as_bytes(), author, id, &body)
                .map_err(|reason| anyhow!(reason))?;
        }
        self.0.ingest(topic, &request.join).await?;
        space.sender.broadcast(request.join.clone().into()).await?;
        self.0.store.events_missing(topic, &[])
    }
}

impl ProtocolHandler for JoinHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let remote = connection.remote_id();
        let (mut send, mut recv) = connection.accept_bi().await?;
        let bytes = recv
            .read_to_end(MAX_SYNC_REQUEST)
            .await
            .map_err(accept_err)?;
        let response = match JoinRequest::decode(&bytes) {
            Ok(request) => match self.handle(remote, request).await {
                Ok(events) => JoinResponse::Accepted { events },
                Err(e) => JoinResponse::Rejected {
                    reason: format!("{e:#}"),
                },
            },
            Err(e) => JoinResponse::Rejected {
                reason: format!("bad request: {e}"),
            },
        };
        send.write_all(&response.encode())
            .await
            .map_err(accept_err)?;
        send.finish()?;
        connection.closed().await;
        Ok(())
    }
}

// ── attachments ──────────────────────────────────────────────

fn mime_for(name: &str) -> &'static str {
    match name
        .rsplit('.')
        .next()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("txt" | "md" | "log") => "text/plain",
        Some("pdf") => "application/pdf",
        Some("zip") => "application/zip",
        _ => "application/octet-stream",
    }
}

/// Binds a DM invite to the space it travels in, its sender and recipient, so
/// a member can't repost someone else's invite as their own.
fn dm_aad(via: &[u8; 32], from: &[u8; 32], to: &[u8; 32]) -> Vec<u8> {
    [b"budz-dm-v2".as_slice(), via, from, to].concat()
}

/// Rejects content no honest client sends (it stays stored as undecryptable).
fn content_sane(c: &Content) -> bool {
    match c {
        Content::React { emoji, .. } => valid_emoji(emoji),
        _ => true,
    }
}

/// A reaction is a short emoji-like string (no whitespace, at most 32 bytes).
fn valid_emoji(e: &str) -> bool {
    !e.is_empty() && e.len() <= 32 && !e.chars().any(char::is_whitespace)
}

/// Most relays a shared list may carry.
const MAX_SHARED_RELAYS: usize = 8;

/// Valid https relay URLs from a shared list (plain http only in debug builds,
/// for local testing), deduplicated and capped.
fn parse_shared_relays(urls: &[String]) -> Vec<RelayUrl> {
    let mut out: Vec<RelayUrl> = Vec::new();
    for u in urls {
        let Ok(url) = u.parse::<RelayUrl>() else {
            continue;
        };
        let ok = url.scheme() == "https" || (cfg!(debug_assertions) && url.scheme() == "http");
        if ok && !out.contains(&url) && out.len() < MAX_SHARED_RELAYS {
            out.push(url);
        }
    }
    out
}

/// The real type of `bytes`, by content. Text only when it's valid UTF-8 without
/// control characters. Anything unrecognised is `Other` and never opened directly.
pub fn sniff(bytes: &[u8]) -> (FileKind, &'static str) {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => (FileKind::Image, "png"),
        [0xFF, 0xD8, 0xFF, ..] => (FileKind::Image, "jpg"),
        [b'G', b'I', b'F', b'8', ..] => (FileKind::Image, "gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => (FileKind::Image, "webp"),
        [b'%', b'P', b'D', b'F', ..] => (FileKind::Pdf, "pdf"),
        _ if std::str::from_utf8(bytes).is_ok_and(|t| {
            !t.chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        }) =>
        {
            (FileKind::Text, "txt")
        }
        _ => (FileKind::Other, "download"),
    }
}

/// Name for the decrypted copy: the extension comes from the sniffed type, so
/// `photo.png.app` becomes `photo.png.app.download`, never something runnable.
fn display_name(name: &str, ext: &str) -> String {
    let name = safe_name(name);
    if name.to_ascii_lowercase().ends_with(&format!(".{ext}")) {
        name
    } else {
        format!("{name}.{ext}")
    }
}

/// A file name safe to write: no path separators or leading dots.
fn safe_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " ._-()".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_start_matches('.').trim();
    if cleaned.is_empty() {
        "file".into()
    } else {
        cleaned.chars().take(120).collect()
    }
}

impl Inner {
    fn blob_path(&self, hash: &[u8; 32]) -> PathBuf {
        self.files_dir
            .join("blobs")
            .join(crate::update::to_hex(hash))
    }

    fn cache_dir(&self, file: &FileRef) -> PathBuf {
        self.files_dir
            .join("files")
            .join(&crate::update::to_hex(&file.hash)[..16])
    }

    async fn save_blob(&self, hash: &[u8; 32], blob: &[u8]) -> anyhow::Result<()> {
        let path = self.blob_path(hash);
        tokio::fs::create_dir_all(path.parent().unwrap()).await?;
        tokio::fs::write(path, blob).await?;
        Ok(())
    }

    async fn cache_file(
        &self,
        file: &FileRef,
        plain: &[u8],
    ) -> anyhow::Result<(PathBuf, FileKind)> {
        let (kind, ext) = sniff(plain);
        let dir = self.cache_dir(file);
        tokio::fs::create_dir_all(&dir).await?;
        let path = dir.join(display_name(&file.name, ext));
        tokio::fs::write(&path, plain).await?;
        Ok((path, kind))
    }

    async fn open_file(
        &self,
        space: SpaceId,
        file: &FileRef,
        author: EndpointId,
    ) -> anyhow::Result<(PathBuf, FileKind)> {
        let blob = match tokio::fs::read(self.blob_path(&file.hash)).await {
            Ok(b) => b,
            Err(_) => {
                let blob = self.fetch_blob(space, &file.hash, author).await?;
                self.save_blob(&file.hash, &blob).await?;
                blob
            }
        };
        let plain = crypto::open_blob(&file.key, &blob)?;
        self.cache_file(file, &plain).await
    }

    async fn fetch_missing_files(&self) -> anyhow::Result<()> {
        let spaces: Vec<TopicId> = self.store.spaces()?.into_iter().map(|s| s.id).collect();
        for topic in spaces {
            for (file, author) in self.store.attachments(topic)? {
                if author == self.me() || self.blob_path(&file.hash).exists() {
                    continue;
                }
                match self.fetch_blob(topic, &file.hash, author).await {
                    Ok(blob) => self.save_blob(&file.hash, &blob).await?,
                    Err(e) => tracing::debug!("keep files: {} not yet: {e:#}", file.name),
                }
            }
        }
        Ok(())
    }

    /// Asks the author first, then other recently seen members. Each next
    /// peer is asked after a short head start for the previous ones, so an
    /// offline author doesn't stall the download until its connect times out.
    async fn fetch_blob(
        &self,
        space: SpaceId,
        hash: &[u8; 32],
        author: EndpointId,
    ) -> anyhow::Result<Vec<u8>> {
        const HEAD_START: Duration = Duration::from_millis(1500);
        const PER_PEER: Duration = Duration::from_secs(60);
        let mut peers = vec![author];
        for p in self.store.recent_peers(space, 8)? {
            if !peers.contains(&p) && p != self.me() {
                peers.push(p);
            }
        }
        let this = self
            .this
            .get()
            .and_then(std::sync::Weak::upgrade)
            .context("node is shutting down")?;
        let mut tasks = tokio::task::JoinSet::new();
        for (i, peer) in peers.into_iter().enumerate() {
            let (this, hash) = (this.clone(), *hash);
            tasks.spawn(async move {
                tokio::time::sleep(HEAD_START * i as u32).await;
                let got =
                    tokio::time::timeout(PER_PEER, this.request_blob(peer, space, &hash)).await;
                (peer, got)
            });
        }
        let mut last = anyhow!("nobody who has this file is online");
        while let Some(done) = tasks.join_next().await {
            let Ok((peer, got)) = done else { continue };
            match got {
                Ok(Ok(Some(blob))) if blake3::hash(&blob).as_bytes() == hash => {
                    tasks.abort_all();
                    return Ok(blob);
                }
                Ok(Ok(Some(_))) => last = anyhow!("{} sent a corrupted file", peer.fmt_short()),
                Ok(Ok(None)) => {}
                Ok(Err(e)) => last = e,
                Err(_) => last = anyhow!("{} took too long", peer.fmt_short()),
            }
        }
        Err(last)
    }

    async fn request_blob(
        &self,
        peer: EndpointId,
        space: SpaceId,
        hash: &[u8; 32],
    ) -> anyhow::Result<Option<Vec<u8>>> {
        let conn = self
            .endpoint
            .connect(EndpointAddr::new(peer), BLOB_ALPN)
            .await?;
        let (mut send, mut recv) = conn.open_bi().await?;
        send.write_all(
            &BlobRequest {
                topic: *space.as_bytes(),
                hash: *hash,
            }
            .encode(),
        )
        .await?;
        send.finish()?;
        let response =
            BlobResponse::decode(&recv.read_to_end(MAX_FILE_BYTES as usize + 1024).await?)?;
        conn.close(0u32.into(), b"done");
        Ok(match response {
            BlobResponse::Found(b) => Some(b),
            BlobResponse::Missing => None,
        })
    }
}

/// Serves encrypted attachment blobs to members of the space they're asked for.
struct BlobHandler(Arc<Inner>);

impl std::fmt::Debug for BlobHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BlobHandler")
    }
}

impl ProtocolHandler for BlobHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let remote = connection.remote_id();
        let (mut send, mut recv) = connection.accept_bi().await?;
        let request = BlobRequest::decode(&recv.read_to_end(1024).await.map_err(accept_err)?)
            .map_err(accept_err)?;
        let member = self
            .0
            .rt
            .lock()
            .unwrap()
            .get(&TopicId::from_bytes(request.topic))
            .is_some_and(|rt| rt.membership.is_active(&remote));
        if !member {
            return Err(accept_err("blob requested by a non-member"));
        }
        let response = match tokio::fs::read(self.0.blob_path(&request.hash)).await {
            Ok(blob) => BlobResponse::Found(blob),
            Err(_) => BlobResponse::Missing,
        };
        send.write_all(&response.encode())
            .await
            .map_err(accept_err)?;
        send.finish()?;
        connection.closed().await;
        Ok(())
    }
}

// ── voice networking ─────────────────────────────────────────

struct VoiceSession {
    space: SpaceId,
    room: String,
    engine: Arc<budz_voice::Engine>,
    conns: Arc<Mutex<HashMap<EndpointId, Connection>>>,
    muted: bool,
    deafened: bool,
}

impl Inner {
    async fn update_voice_state(
        &self,
        space: SpaceId,
        peer: EndpointId,
        state: Option<VoiceState>,
    ) {
        let previous = {
            let mut states = self.voice_states.lock().unwrap();
            match &state {
                Some(st) => states.insert((space, peer), st.clone()),
                None => states.remove(&(space, peer)),
            }
        };
        if previous == state {
            return;
        }
        self.emit(CoreEvent::Voice {
            space,
            peer,
            state: state.clone(),
        })
        .await;
        // Hang up on someone who left our room; dial someone who joined it.
        let ours = self
            .voice
            .lock()
            .unwrap()
            .as_ref()
            .filter(|s| s.space == space)
            .map(|s| (s.room.clone(), s.conns.clone(), s.engine.clone()));
        if let Some((room, conns, engine)) = ours {
            if state.as_ref().is_none_or(|st| st.room != room) {
                if let Some(conn) = conns.lock().unwrap().remove(&peer) {
                    conn.close(0u32.into(), b"left room");
                }
                engine.remove_peer(peer.as_bytes());
            } else {
                self.connect_voice_peers();
            }
        }
    }

    /// Dials room members we aren't connected to. The lower key dials, so each
    /// pair gets exactly one connection.
    fn connect_voice_peers(&self) {
        let Some(this) = self.this.get().and_then(std::sync::Weak::upgrade) else {
            return;
        };
        let me = self.me();
        let targets: Vec<EndpointId> = {
            let voice = self.voice.lock().unwrap();
            let Some(session) = voice.as_ref() else {
                return;
            };
            let conns = session.conns.lock().unwrap();
            self.voice_states
                .lock()
                .unwrap()
                .iter()
                .filter(|((sp, peer), st)| {
                    *sp == session.space
                        && st.room == session.room
                        && me < *peer
                        && !conns.contains_key(peer)
                })
                .map(|((_, peer), _)| *peer)
                .collect()
        };
        for peer in targets {
            let inner = this.clone();
            tokio::spawn(async move {
                if let Err(e) = inner.dial_voice(peer).await {
                    tracing::warn!("voice dial to {} failed: {e:#}", peer.fmt_short());
                }
            });
        }
    }

    async fn dial_voice(self: Arc<Self>, peer: EndpointId) -> anyhow::Result<()> {
        let (space, room) = {
            let voice = self.voice.lock().unwrap();
            let s = voice.as_ref().context("not in voice")?;
            (s.space, s.room.clone())
        };
        let conn = self
            .endpoint
            .connect(EndpointAddr::new(peer), VOICE_ALPN)
            .await?;
        let (mut send, _recv) = conn.open_bi().await?;
        send.write_all(
            &VoiceHello {
                topic: *space.as_bytes(),
                room: room.clone(),
            }
            .encode(),
        )
        .await?;
        send.finish()?;
        self.run_voice_conn(space, room, peer, conn).await;
        Ok(())
    }

    /// Registers a voice connection and feeds its datagrams to the engine until it closes.
    async fn run_voice_conn(
        &self,
        space: SpaceId,
        room: String,
        peer: EndpointId,
        conn: Connection,
    ) {
        let engine = {
            let voice = self.voice.lock().unwrap();
            let Some(s) = voice
                .as_ref()
                .filter(|s| s.space == space && s.room == room)
            else {
                conn.close(0u32.into(), b"not in that room");
                return;
            };
            s.conns.lock().unwrap().insert(peer, conn.clone());
            Arc::downgrade(&s.engine)
        };
        while let Ok(datagram) = conn.read_datagram().await {
            let Some(engine) = engine.upgrade() else {
                break;
            };
            engine.push_packet(*peer.as_bytes(), &datagram);
        }
        if let Some(s) = self.voice.lock().unwrap().as_ref() {
            let mut conns = s.conns.lock().unwrap();
            if conns
                .get(&peer)
                .is_some_and(|c| c.stable_id() == conn.stable_id())
            {
                conns.remove(&peer);
            }
            s.engine.remove_peer(peer.as_bytes());
        }
    }
}

/// Reports audio levels to the UI while in voice.
async fn voice_levels(inner: std::sync::Weak<Inner>, engine: std::sync::Weak<budz_voice::Engine>) {
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        tick.tick().await;
        let (Some(inner), Some(engine)) = (inner.upgrade(), engine.upgrade()) else {
            return;
        };
        let levels = engine.levels();
        let ids = |f: fn(&budz_voice::PeerLevel) -> bool| {
            levels
                .peers
                .iter()
                .filter(|(_, l)| f(l))
                .filter_map(|(id, _)| PublicKey::from_bytes(id).ok())
                .collect::<Vec<_>>()
        };
        let speaking = ids(|l| l.speaking);
        let receiving = ids(|l| l.receiving);
        inner
            .emit(CoreEvent::VoiceLevels {
                transmitting: levels.transmitting,
                input_db: levels.input_db,
                speaking,
                receiving,
            })
            .await;
    }
}

/// Accepts voice connections from members in the same room as us.
struct VoiceHandler(Arc<Inner>);

impl std::fmt::Debug for VoiceHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VoiceHandler")
    }
}

impl ProtocolHandler for VoiceHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let remote = connection.remote_id();
        let (_send, mut recv) = connection.accept_bi().await?;
        let hello = VoiceHello::decode(&recv.read_to_end(1024).await.map_err(accept_err)?)
            .map_err(accept_err)?;
        let space = TopicId::from_bytes(hello.topic);
        let member = self
            .0
            .rt
            .lock()
            .unwrap()
            .get(&space)
            .is_some_and(|rt| rt.membership.is_active(&remote));
        if !member {
            return Err(accept_err("voice from a non-member of that space"));
        }
        // No invisible listeners: the peer must have announced this room in their
        // presence. Their announcement can trail their dial slightly, so wait briefly.
        let announced = || {
            self.0
                .voice_states
                .lock()
                .unwrap()
                .get(&(space, remote))
                .is_some_and(|st| st.room == hello.room)
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !announced() {
            if std::time::Instant::now() >= deadline {
                connection.close(403u32.into(), b"not announced in this room");
                return Err(accept_err("voice peer has not announced this room"));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.0
            .run_voice_conn(space, hello.room, remote, connection)
            .await;
        Ok(())
    }
}

#[cfg(test)]
mod sniff_tests {
    use super::*;

    #[test]
    fn type_comes_from_bytes_not_names() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n...").0, FileKind::Image);
        assert_eq!(sniff(b"%PDF-1.7").0, FileKind::Pdf);
        assert_eq!(sniff(b"just some notes\n").0, FileKind::Text);
        assert_eq!(sniff(b"MZ\x90\x00\x03").0, FileKind::Other); // Windows .exe
        assert_eq!(sniff(b"\xcf\xfa\xed\xfe").0, FileKind::Other); // Mach-O binary
        assert_eq!(
            display_name("photo.png.app", "download"),
            "photo.png.app.download"
        );
        assert_eq!(display_name("run.bat", "txt"), "run.bat.txt");
        assert_eq!(display_name("cat.PNG", "png"), "cat.PNG");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn node(name: &str) -> (Node, mpsc::Receiver<CoreEvent>) {
        Node::spawn(NodeConfig {
            identity: Identity::generate(),
            name: name.into(),
            hue: 10,
            relays: vec![],
            bind_port: 0,
            data_dir: None,
        })
        .await
        .unwrap()
    }

    async fn wait_for<F: Fn(&CoreEvent) -> bool>(
        rx: &mut mpsc::Receiver<CoreEvent>,
        f: F,
    ) -> CoreEvent {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let ev = rx.recv().await.expect("events channel closed");
                if f(&ev) {
                    return ev;
                }
            }
        })
        .await
        .expect("timed out waiting for event")
    }

    fn general(node: &Node, space: SpaceId) -> String {
        node.rooms(space)
            .unwrap()
            .into_iter()
            .find(|r| r.name == "general")
            .unwrap()
            .id
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn invite_join_chat_and_remove() {
        let (alice, mut alice_rx) = node("alice").await;
        let (bob, mut bob_rx) = node("bob").await;

        let space = alice.create_space("friends").await.unwrap();
        let ticket = space.invite_ticket().await.unwrap();
        let ticket: SpaceTicket = ticket.to_string().parse().unwrap();

        let bob_space = bob.join_space(&ticket).await.unwrap();
        assert_eq!(
            bob.spaces().unwrap()[0].name,
            "friends",
            "bob decrypted the space name"
        );
        let room = general(&bob, bob_space.id());

        bob_space.send_chat(&room, "hi alice").await.unwrap();
        let ev = wait_for(&mut alice_rx, |e| matches!(e, CoreEvent::Message { .. })).await;
        let CoreEvent::Message { message, .. } = ev else {
            unreachable!()
        };
        assert_eq!(message.text, "hi alice");
        assert_eq!(message.author, bob.id());

        // Alice removes Bob; the key rotates and Bob can't read what follows.
        space.remove_member(bob.id()).await.unwrap();
        assert!(
            !alice
                .members(space.id())
                .unwrap()
                .iter()
                .any(|m| m.id == bob.id())
        );
        let room_a = general(&alice, space.id());
        space.send_chat(&room_a, "after removal").await.unwrap();
        tokio::time::sleep(Duration::from_secs(2)).await;
        while let Ok(ev) = bob_rx.try_recv() {
            if let CoreEvent::Message { message, .. } = ev {
                assert_ne!(
                    message.text, "after removal",
                    "removed member must not decrypt new messages"
                );
            }
        }
        assert!(
            bob.inner
                .current_key(space.id())
                .is_none_or(|(epoch, _)| epoch == 0)
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn removed_member_cannot_backdate_content() {
        let (alice, _a) = node("alice").await;
        let (bob, _b) = node("bob").await;
        let space = alice.create_space("s").await.unwrap();
        let ticket = space.invite_ticket().await.unwrap();
        bob.join_space(&ticket).await.unwrap();
        let topic = space.id();
        let room = general(&alice, topic);
        space.remove_member(bob.id()).await.unwrap();

        // Bob backdates a message to before his removal, sealed with the old key.
        let old_key = *bob.inner.rt.lock().unwrap()[&topic].keys.get(&0).unwrap();
        let removed_at = alice.inner.rt.lock().unwrap()[&topic].membership.members[&bob.id()]
            .removed
            .unwrap();
        let id = Ulid::from_parts(removed_at.timestamp_ms() - 1, 0);
        let aad = crypto::aad(topic.as_bytes(), bob.id().as_bytes(), Some(&id.to_bytes()));
        let content = Content::Chat {
            room: room.clone(),
            text: "forged".into(),
        };
        let forged = bob.inner.sign(&Payload::Event(Event {
            id,
            body: EventBody::Content(crypto::seal(&old_key, 0, &aad, &content.encode())),
        }));
        assert!(alice.inner.ingest(topic, &forged).await.is_err());
        assert!(
            !alice
                .history(topic, &room, 100)
                .unwrap()
                .iter()
                .any(|m| m.text == "forged")
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn only_the_owner_removes() {
        let (alice, _a) = node("alice").await;
        let (bob, _b) = node("bob").await;
        let (carol, _c) = node("carol").await;
        let space = alice.create_space("s").await.unwrap();
        let admin_ticket = space
            .create_invite(Role::Admin, INVITE_TTL, 1)
            .await
            .unwrap();
        let bob_space = bob.join_space(&admin_ticket).await.unwrap();
        carol
            .join_space(&space.invite_ticket().await.unwrap())
            .await
            .unwrap_or_else(|e| panic!("carol join: {e:#}"));
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(bob_space.remove_member(carol.id()).await.is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn presence_typing_and_links() {
        let (alice, mut alice_rx) = node("alice").await;
        let (bob, _b) = node("bob").await;
        let space = alice.create_space("s").await.unwrap();
        let bob_space = bob
            .join_space(&space.invite_ticket().await.unwrap())
            .await
            .unwrap();
        let room = general(&bob, bob_space.id());
        // Signals are ephemeral: wait until bob is a gossip neighbor.
        wait_for(
            &mut alice_rx,
            |e| matches!(e, CoreEvent::PeerUp { peer, .. } if *peer == bob.id()),
        )
        .await;

        // Ephemeral signals can race gossip link setup: repeat until seen.
        let mut seen_typing = false;
        let mut seen_idle = false;
        for _ in 0..40 {
            bob_space.typing(&room).await.unwrap();
            bob.set_idle(true).await;
            tokio::time::sleep(Duration::from_millis(250)).await;
            while let Ok(ev) = alice_rx.try_recv() {
                match ev {
                    CoreEvent::Typing { peer, room: r, .. } if peer == bob.id() => {
                        assert_eq!(r, room);
                        seen_typing = true;
                    }
                    CoreEvent::Presence {
                        peer,
                        status: Status::Idle,
                        ..
                    } if peer == bob.id() => {
                        seen_idle = true;
                    }
                    _ => {}
                }
            }
            if seen_typing && seen_idle {
                break;
            }
        }
        assert!(
            seen_typing && seen_idle,
            "typing {seen_typing}, idle {seen_idle}"
        );

        let links = alice.inner.links();
        let link = links
            .iter()
            .find(|l| l.peer == bob.id())
            .expect("link to bob");
        assert!(link.direct, "local peers connect directly");

        bob.shutdown().await.unwrap();
        wait_for(&mut alice_rx, |e| {
            matches!(
                e,
                CoreEvent::Presence {
                    status: Status::Offline,
                    ..
                }
            )
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn backup_restores_identity_spaces_and_keys() {
        let (alice, _a) = node("alice").await;
        let (bob, mut bob_rx) = node("bob").await;
        let space = alice.create_space("crew").await.unwrap();
        let topic = space.id();
        let bob_space = bob
            .join_space(&space.invite_ticket().await.unwrap())
            .await
            .unwrap();
        let room = general(&bob, topic);
        let alice_id = alice.id();
        let text = alice.backup().unwrap().to_text();
        alice.shutdown().await.unwrap(); // the old device is gone

        let dir = std::env::temp_dir().join(format!("budz-restore-node-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let profile = crate::Profile { dir: dir.clone() };
        let backup = crate::backup::Backup::from_text(&text).unwrap();
        crate::backup::restore(&profile, &backup).unwrap();
        let (restored, mut restored_rx) = Node::spawn(NodeConfig {
            identity: profile.identity().unwrap(),
            name: "alice".into(),
            hue: 10,
            relays: vec![],
            bind_port: 0,
            data_dir: Some(dir.clone()),
        })
        .await
        .unwrap();
        assert_eq!(restored.id(), alice_id, "same identity");
        // No relays in tests: give the restored device bob's direct address
        // (in real use the backup's relays make bob reachable).
        restored
            .inner
            .lookup
            .add_endpoint_info(bob.inner.endpoint.addr());
        let resumed = restored.resume().await.unwrap();
        assert_eq!(resumed.len(), 1);

        bob_space.send_chat(&room, "welcome back").await.unwrap();
        let ev = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                match restored_rx.recv().await {
                    Some(CoreEvent::Message { message, .. }) if message.text == "welcome back" => {
                        break message;
                    }
                    Some(_) => {}
                    None => panic!("events closed"),
                }
            }
        })
        .await
        .expect("restored device receives and decrypts");
        assert_eq!(ev.author, bob.id());

        restored
            .space(topic)
            .unwrap()
            .send_chat(&room, "thanks")
            .await
            .unwrap();
        wait_for(
            &mut bob_rx,
            |e| matches!(e, CoreEvent::Message { message, .. } if message.text == "thanks"),
        )
        .await;
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ids_sort_after_seen_events_despite_clock_skew() {
        let (alice, _a) = node("alice").await;
        let topic = TopicId::from_bytes([7; 32]);
        // Bob's clock is a minute ahead: our next message must still sort after his.
        let bobs = Ulid::from_parts(now_ms() + 60_000, 0);
        alice.inner.observe(topic, bobs);
        assert!(alice.inner.next_id(topic) > bobs);
        // A timestamp an hour ahead is ignored rather than followed.
        let wild = Ulid::from_parts(now_ms() + 3_600_000, 0);
        alice.inner.observe(topic, wild);
        assert!(alice.inner.next_id(topic) < wild);
        // Ids are strictly increasing even within one millisecond.
        let a = alice.inner.next_id(topic);
        let b = alice.inner.next_id(topic);
        assert!(b > a);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn attachments_are_encrypted_fetched_and_decrypted() {
        let (alice, _a) = node("alice").await;
        let (bob, mut bob_rx) = node("bob").await;
        let space = alice.create_space("s").await.unwrap();
        let topic = space.id();
        bob.join_space(&space.invite_ticket().await.unwrap())
            .await
            .unwrap();
        wait_for(&mut bob_rx, |e| matches!(e, CoreEvent::PeerUp { .. })).await;
        let room = general(&alice, topic);

        let original: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let path = std::env::temp_dir().join(format!("budz-att-{}.png", rand::random::<u64>()));
        std::fs::write(&path, &original).unwrap();
        space.send_file(&room, &path, "screenshot").await.unwrap();

        let ev = wait_for(
            &mut bob_rx,
            |e| matches!(e, CoreEvent::Message { message, .. } if message.file.is_some()),
        )
        .await;
        let CoreEvent::Message { message, .. } = ev else {
            unreachable!()
        };
        let file = message.file.unwrap();
        assert_eq!(
            (file.mime.as_str(), message.text.as_str()),
            ("image/png", "screenshot")
        );
        // The blob on alice's disk is ciphertext, not the original.
        let blob = std::fs::read(alice.inner.blob_path(&file.hash)).unwrap();
        assert!(blob.windows(64).all(|w| w != &original[..64]));

        let (local, kind) = bob.open_file(topic, &file, alice.id()).await.unwrap();
        assert_eq!(std::fs::read(&local).unwrap(), original);
        // Named .png but not a PNG: unknown, saved as .download, never opened directly.
        assert_eq!(kind, FileKind::Other);
        assert!(local.to_string_lossy().ends_with(".png.download"));
        std::fs::remove_file(path).ok();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn always_on_member_keeps_files_when_the_sender_is_gone() {
        let (alice, _a) = node("alice").await;
        let (bob, mut bob_rx) = node("bob").await;
        let (keeper, mut keeper_rx) = node("keeper").await;
        let space = alice.create_space("s").await.unwrap();
        let topic = space.id();
        keeper
            .join_space(&space.invite_ticket().await.unwrap())
            .await
            .unwrap();
        wait_for(&mut keeper_rx, |e| matches!(e, CoreEvent::PeerUp { .. })).await;
        bob.join_space(&space.invite_ticket().await.unwrap())
            .await
            .unwrap();
        wait_for(&mut bob_rx, |e| matches!(e, CoreEvent::PeerUp { .. })).await;
        keeper.keep_files();

        let path = std::env::temp_dir().join(format!("budz-keep-{}.txt", rand::random::<u64>()));
        std::fs::write(&path, b"patch notes").unwrap();
        space
            .send_file(&general(&alice, topic), &path, "")
            .await
            .unwrap();
        let ev = wait_for(
            &mut bob_rx,
            |e| matches!(e, CoreEvent::Message { message, .. } if message.file.is_some()),
        )
        .await;
        let CoreEvent::Message { message, .. } = ev else {
            unreachable!()
        };
        let file = message.file.unwrap();

        // The keeper fetches it on its own, still encrypted.
        let kept = keeper.inner.blob_path(&file.hash);
        for _ in 0..100 {
            if kept.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(kept.exists(), "keeper didn't fetch the file");
        assert_ne!(std::fs::read(&kept).unwrap(), b"patch notes");

        // Alice leaves; bob still gets the file, from the keeper.
        alice.shutdown().await.unwrap();
        let (local, kind) = bob.open_file(topic, &file, message.author).await.unwrap();
        assert_eq!(std::fs::read(local).unwrap(), b"patch notes");
        assert_eq!(kind, FileKind::Text);
        std::fs::remove_file(path).ok();
    }

    async fn msg_id(rx: &mut mpsc::Receiver<CoreEvent>, text: &str) -> Ulid {
        let CoreEvent::Message { message, .. } = wait_for(
            rx,
            |e| matches!(e, CoreEvent::Message { message, .. } if message.text == text),
        )
        .await
        else {
            unreachable!()
        };
        message.id
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn search_finds_current_text_and_jumps_back() {
        let (alice, _a) = node("alice").await;
        let space = alice.create_space("s").await.unwrap();
        let topic = space.id();
        let room = general(&alice, topic);
        space
            .send_chat(&room, "meet at 9pm for ranked")
            .await
            .unwrap();
        space.send_chat(&room, "100% sure").await.unwrap();
        for i in 0..30 {
            space
                .send_chat(&room, &format!("filler {i}"))
                .await
                .unwrap();
        }
        let hits = alice.search(Some(topic), "RANKED", 10).unwrap();
        assert_eq!(hits.len(), 1);
        let (_, hit) = &hits[0];
        // LIKE wildcards in the query are literal.
        assert_eq!(alice.search(None, "100%", 10).unwrap().len(), 1);
        assert!(alice.search(None, "0_", 10).unwrap().is_empty());

        // Edited text is what's searched; deleted messages vanish.
        space
            .edit_message(hit.id, "meet at 10pm for ranked")
            .await
            .unwrap();
        assert!(alice.search(None, "9pm", 10).unwrap().is_empty());
        assert_eq!(alice.search(None, "10pm", 10).unwrap().len(), 1);

        // Jumping loads history far enough back to include the hit.
        let around = alice.history_around(topic, &room, hit.id, 5).unwrap();
        assert!(around.iter().any(|m| m.id == hit.id));
        assert!(around.len() >= 32);

        space.delete_message(hit.id).await.unwrap();
        assert!(alice.search(None, "ranked", 10).unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn direct_messages_are_private_two_person_spaces() {
        let (alice, _a) = node("alice").await;
        let (bob, mut bob_rx) = node("bob").await;
        let (carol, mut carol_rx) = node("carol").await;
        let space = alice.create_space("s").await.unwrap();
        let topic = space.id();
        for (n, rx) in [(&bob, &mut bob_rx), (&carol, &mut carol_rx)] {
            n.join_space(&space.invite_ticket().await.unwrap())
                .await
                .unwrap();
            wait_for(rx, |e| matches!(e, CoreEvent::PeerUp { .. })).await;
        }

        let dm = alice.start_dm(topic, bob.id()).await.unwrap();
        // Reusing: asking again gives the same space.
        assert_eq!(alice.start_dm(topic, bob.id()).await.unwrap(), dm);
        let CoreEvent::DmInvite { from, ticket } =
            wait_for(&mut bob_rx, |e| matches!(e, CoreEvent::DmInvite { .. })).await
        else {
            unreachable!()
        };
        assert_eq!(from, alice.id());
        let joined = bob.accept_dm(from, &ticket).await.unwrap().unwrap();
        assert_eq!(joined, dm);
        assert!(
            bob.spaces()
                .unwrap()
                .iter()
                .any(|s| s.id == dm && s.dm == Some(alice.id()))
        );

        // Carol saw the invite go by but can't open it.
        tokio::time::sleep(Duration::from_millis(300)).await;
        while let Ok(e) = carol_rx.try_recv() {
            assert!(
                !matches!(e, CoreEvent::DmInvite { .. }),
                "carol opened bob's DM invite"
            );
        }

        wait_for(
            &mut bob_rx,
            |e| matches!(e, CoreEvent::PeerUp { space, .. } if *space == dm),
        )
        .await;
        let room = general(&alice, dm);
        alice
            .space(dm)
            .unwrap()
            .send_chat(&room, "psst")
            .await
            .unwrap();
        msg_id(&mut bob_rx, "psst").await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn screen_sharing_streams_frames_to_members() {
        let (alice, _a) = node("alice").await;
        let (bob, mut bob_rx) = node("bob").await;
        let space = alice.create_space("s").await.unwrap();
        let topic = space.id();
        bob.join_space(&space.invite_ticket().await.unwrap())
            .await
            .unwrap();
        wait_for(&mut bob_rx, |e| matches!(e, CoreEvent::PeerUp { .. })).await;

        alice.start_screen(topic, "lounge").await.unwrap();
        wait_for(&mut bob_rx, |e| {
            matches!(e, CoreEvent::ScreenShare { on: true, .. })
        })
        .await;
        alice.screen_frame(b"frame-1".to_vec());
        bob.watch_screen(topic, alice.id());
        wait_for(
            &mut bob_rx,
            |e| matches!(e, CoreEvent::ScreenFrame { jpeg, .. } if jpeg == b"frame-1"),
        )
        .await;
        alice.screen_frame(b"frame-2".to_vec());
        wait_for(
            &mut bob_rx,
            |e| matches!(e, CoreEvent::ScreenFrame { jpeg, .. } if jpeg == b"frame-2"),
        )
        .await;

        alice.stop_screen().await;
        wait_for(&mut bob_rx, |e| matches!(e, CoreEvent::ScreenEnded { .. })).await;
        wait_for(&mut bob_rx, |e| {
            matches!(e, CoreEvent::ScreenShare { on: false, .. })
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn replies_and_reactions() {
        let (alice, mut alice_rx) = node("alice").await;
        let (bob, mut bob_rx) = node("bob").await;
        let space = alice.create_space("s").await.unwrap();
        let topic = space.id();
        bob.join_space(&space.invite_ticket().await.unwrap())
            .await
            .unwrap();
        wait_for(&mut bob_rx, |e| matches!(e, CoreEvent::PeerUp { .. })).await;
        let room = general(&alice, topic);
        let bob_space = bob.space(topic).unwrap();

        space.send_chat(&room, "gg?").await.unwrap();
        let q = msg_id(&mut bob_rx, "gg?").await;
        bob_space.reply(&room, "gg", q).await.unwrap();
        let ev = wait_for(
            &mut alice_rx,
            |e| matches!(e, CoreEvent::Message { message, .. } if message.text == "gg"),
        )
        .await;
        let CoreEvent::Message { message, .. } = ev else {
            unreachable!()
        };
        let preview = message.reply_to.unwrap();
        assert_eq!(
            (preview.id, preview.author, preview.text.as_str()),
            (q, Some(alice.id()), "gg?")
        );

        // Both react, bob changes his mind; newest toggle per person wins.
        bob_space.react(q, "🔥", true).await.unwrap();
        space.react(q, "🔥", true).await.unwrap();
        bob_space.react(q, "🔥", false).await.unwrap();
        bob_space.react(q, "👍", true).await.unwrap();
        assert!(bob_space.react(q, "two words", true).await.is_err());
        wait_for(&mut alice_rx, |e| {
            matches!(e, CoreEvent::ReactionsChanged { reactions, .. }
                if reactions.len() == 2 && reactions[0].by == vec![alice.id()])
        })
        .await;
        let history = alice.history(topic, &room, 50).unwrap();
        let original = history.iter().find(|m| m.id == q).unwrap();
        let summary: Vec<(&str, usize)> = original
            .reactions
            .iter()
            .map(|r| (r.emoji.as_str(), r.by.len()))
            .collect();
        assert_eq!(summary, vec![("🔥", 1), ("👍", 1)]);
        let reply = history.iter().find(|m| m.text == "gg").unwrap();
        assert_eq!(reply.reply_to.as_ref().unwrap().id, q);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn edits_and_deletes_follow_the_rules() {
        let (alice, mut alice_rx) = node("alice").await;
        let (bob, mut bob_rx) = node("bob").await;
        let space = alice.create_space("s").await.unwrap();
        let topic = space.id();
        bob.join_space(&space.invite_ticket().await.unwrap())
            .await
            .unwrap();
        wait_for(&mut bob_rx, |e| matches!(e, CoreEvent::PeerUp { .. })).await;
        let room = general(&alice, topic);
        let bob_space = bob.space(topic).unwrap();

        bob_space.send_chat(&room, "helo").await.unwrap();
        let typo = msg_id(&mut alice_rx, "helo").await;
        bob_space.send_chat(&room, "spam").await.unwrap();
        let spam = msg_id(&mut alice_rx, "spam").await;

        // Bob fixes his typo; alice sees it live and in history.
        bob_space.edit_message(typo, "hello").await.unwrap();
        wait_for(&mut alice_rx, |e| {
            matches!(e, CoreEvent::MessageEdited { id, text, .. } if *id == typo && text == "hello")
        })
        .await;
        let history = alice.history(topic, &room, 50).unwrap();
        let fixed = history.iter().find(|m| m.id == typo).unwrap();
        assert_eq!((fixed.text.as_str(), fixed.edited), ("hello", true));

        // Alice (owner) can't edit bob's message, but can delete it.
        assert!(space.edit_message(spam, "pwned").await.is_err());
        space.delete_message(spam).await.unwrap();
        wait_for(
            &mut bob_rx,
            |e| matches!(e, CoreEvent::MessageDeleted { id, .. } if *id == spam),
        )
        .await;
        assert!(
            bob.history(topic, &room, 50)
                .unwrap()
                .iter()
                .all(|m| m.id != spam)
        );

        // Bob, a plain member, can't delete alice's messages, even by forging.
        space.send_chat(&room, "rules").await.unwrap();
        let rules = msg_id(&mut bob_rx, "rules").await;
        assert!(bob_space.delete_message(rules).await.is_err());
        bob_space
            .publish_content(Content::Delete { target: rules })
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            alice
                .history(topic, &room, 50)
                .unwrap()
                .iter()
                .any(|m| m.id == rules)
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn renaming_reaches_members_right_away() {
        let (alice, _a) = node("alice").await;
        let (bob, mut bob_rx) = node("bob").await;
        let space = alice.create_space("s").await.unwrap();
        bob.join_space(&space.invite_ticket().await.unwrap())
            .await
            .unwrap();
        wait_for(&mut bob_rx, |e| matches!(e, CoreEvent::PeerUp { .. })).await;
        assert!(alice.set_profile("  ", 10).await.is_err());
        alice.set_profile("Alice the Great", 200).await.unwrap();
        wait_for(&mut bob_rx, |e| {
            matches!(e, CoreEvent::PeerNamed { name, hue: Some(200), .. } if name == "Alice the Great")
        })
        .await;
        assert_eq!(alice.name(), "Alice the Great");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn admins_can_move_a_space_to_new_relays() {
        let (alice, mut alice_rx) = node("alice").await;
        let (bob, mut bob_rx) = node("bob").await;
        let space = alice.create_space("s").await.unwrap();
        let topic = space.id();
        bob.join_space(&space.invite_ticket().await.unwrap())
            .await
            .unwrap();
        wait_for(&mut bob_rx, |e| matches!(e, CoreEvent::PeerUp { .. })).await;
        let bob_space = bob.space(topic).unwrap();

        // A plain member can't, locally or by forging the content.
        let rogue: RelayUrl = "https://rogue.invalid".parse().unwrap();
        assert!(
            bob_space
                .share_relays(std::slice::from_ref(&rogue))
                .await
                .is_err()
        );
        bob_space
            .publish_content(Content::Relays {
                urls: vec![rogue.to_string()],
            })
            .await
            .unwrap();
        // Even one dated far in the future must not block the owner's later list.
        let future = Ulid::from_parts(now_ms() + 365 * 24 * 3600 * 1000, 0);
        let aad = crypto::aad(
            topic.as_bytes(),
            bob.id().as_bytes(),
            Some(&future.to_bytes()),
        );
        let (epoch, key) = bob.inner.current_key(topic).unwrap();
        let content = Content::Relays {
            urls: vec![rogue.to_string()],
        };
        let sealed = crypto::seal(&key, epoch, &aad, &content.encode());
        bob_space
            .publish_with_id(future, EventBody::Content(sealed))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;

        // The owner can; members switch right away and remember it for the space.
        let new: RelayUrl = "https://relay-new.invalid".parse().unwrap();
        space
            .share_relays(std::slice::from_ref(&new))
            .await
            .unwrap();
        let ev = wait_for(&mut bob_rx, |e| matches!(e, CoreEvent::SpaceRelays { .. })).await;
        let CoreEvent::SpaceRelays { relays, .. } = ev else {
            unreachable!()
        };
        assert_eq!(relays, vec![new.clone()]);
        assert!(bob.inner.relays.lock().unwrap().contains(&new));
        let stored = bob.inner.store.spaces().unwrap();
        assert_eq!(
            stored.iter().find(|s| s.id == topic).unwrap().relays,
            vec![new]
        );

        // Alice never applied bob's forged list.
        assert!(!alice.inner.relays.lock().unwrap().contains(&rogue));
        while let Ok(e) = alice_rx.try_recv() {
            assert!(
                !matches!(&e, CoreEvent::SpaceRelays { relays, .. } if relays.contains(&rogue)),
                "member's relay list was applied"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn invite_uses_are_enforced() {
        let (alice, _rx) = node("alice").await;
        let (bob, _b) = node("bob").await;
        let (carol, _c) = node("carol").await;
        let space = alice.create_space("s").await.unwrap();
        let ticket = space
            .create_invite(Role::Member, INVITE_TTL, 1)
            .await
            .unwrap();
        bob.join_space(&ticket).await.unwrap();
        assert!(
            carol.join_space(&ticket).await.is_err(),
            "second use must be rejected"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn classical_only_peers_are_refused() {
        let (alice, _rx) = node("alice").await;
        let mut classical = (*iroh_relay::tls::default_provider()).clone();
        classical
            .kx_groups
            .retain(|g| g.name() != rustls::NamedGroup::X25519MLKEM768);
        let old = Endpoint::builder(presets::Minimal)
            .crypto_provider(Arc::new(classical))
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await
            .unwrap();
        let addr = alice.inner.endpoint.addr();
        let result =
            tokio::time::timeout(Duration::from_secs(10), old.connect(addr, JOIN_ALPN)).await;
        assert!(
            !matches!(result, Ok(Ok(_))),
            "a peer without X25519MLKEM768 must not complete a handshake"
        );

        // Control: the same dial with iroh's default (hybrid-capable) provider succeeds,
        // so the failure above is the key exchange and not something else.
        let modern = Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await
            .unwrap();
        let ok = tokio::time::timeout(
            Duration::from_secs(10),
            modern.connect(alice.inner.endpoint.addr(), JOIN_ALPN),
        )
        .await;
        assert!(
            matches!(ok, Ok(Ok(_))),
            "control connection must succeed: {ok:?}"
        );
    }
}
