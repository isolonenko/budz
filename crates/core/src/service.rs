//! Runs a [`Node`] on its own thread with its own tokio runtime, driven by
//! commands and reporting events. This is the boundary UIs talk to: GPUI has its
//! own executor, so it only touches channels, never tokio directly.

use tokio::sync::mpsc;

use crate::{
    ChatMessage, CoreEvent, Member, Node, NodeConfig, Room, RoomKind, SpaceId, SpaceInfo,
    SpaceTicket,
};

const HISTORY_LIMIT: usize = 500;

#[derive(Debug)]
pub enum Command {
    CreateSpace {
        name: String,
    },
    JoinSpace {
        ticket: String,
    },
    CreateRoom {
        space: SpaceId,
        name: String,
        kind: RoomKind,
    },
    SendChat {
        space: SpaceId,
        room: String,
        text: String,
    },
    LoadHistory {
        space: SpaceId,
        room: String,
    },
    /// The current invite ticket (creating one if needed).
    Ticket {
        space: SpaceId,
    },
    /// Revoke our invites and issue a fresh ticket.
    RenewTicket {
        space: SpaceId,
    },
    RemoveMember {
        space: SpaceId,
        member: crate::EndpointId,
    },
    Reply {
        space: SpaceId,
        room: String,
        text: String,
        reply_to: ulid::Ulid,
    },
    React {
        space: SpaceId,
        id: ulid::Ulid,
        emoji: String,
        on: bool,
    },
    EditMessage {
        space: SpaceId,
        id: ulid::Ulid,
        text: String,
    },
    DeleteMessage {
        space: SpaceId,
        id: ulid::Ulid,
    },
    /// Search message text in one space (or all).
    Search {
        space: Option<SpaceId>,
        query: String,
    },
    /// Load a room's history far enough back to show message `id`.
    Jump {
        space: SpaceId,
        room: String,
        id: ulid::Ulid,
    },
    /// Open (or reuse) a direct-message space with a member of `via`.
    StartDm {
        via: SpaceId,
        peer: crate::EndpointId,
    },
    /// Share what we're playing (`None` stops).
    SetActivity(Option<String>),
    StartScreen {
        space: SpaceId,
        room: String,
    },
    StopScreen,
    /// Newest captured frame (JPEG) while sharing.
    ScreenFrame(Vec<u8>),
    WatchScreen {
        space: SpaceId,
        peer: crate::EndpointId,
    },
    StopWatching,
    /// Change our display name and avatar hue in every space.
    SetProfile {
        name: String,
        hue: u16,
    },
    /// Admins: make every member use these relays for the space.
    ShareRelays {
        space: SpaceId,
        relays: Vec<iroh::RelayUrl>,
    },
    Typing {
        space: SpaceId,
        room: String,
    },
    SetIdle(bool),
    JoinVoice {
        space: SpaceId,
        room: String,
    },
    LeaveVoice,
    VoiceFlags {
        muted: bool,
        deafened: bool,
    },
    /// Push-to-talk key held / released.
    Ptt(bool),
    InputMode(crate::InputMode),
    AudioProcessing {
        echo_cancellation: bool,
        noise_suppression: bool,
    },
    SendFile {
        space: SpaceId,
        room: String,
        path: std::path::PathBuf,
        caption: String,
    },
    /// Get a local copy of an attachment (fetching it if needed).
    OpenFile {
        space: SpaceId,
        file: crate::FileRef,
        author: crate::EndpointId,
        /// Open it with the system's default app once ready.
        reveal: bool,
    },
    /// Relay list edits from Settings; applied immediately.
    AddRelay(crate::RelayUrl),
    RemoveRelay(crate::RelayUrl),
    /// Produce the backup text (identity, spaces, keys).
    Backup,
    /// Per-member playback volume (0.0–2.0) and local mute.
    PeerMix {
        peer: crate::EndpointId,
        gain: f32,
        muted: bool,
    },
}

#[derive(Debug, Clone)]
pub struct SpaceSnapshot {
    pub info: SpaceInfo,
    pub rooms: Vec<Room>,
    pub members: Vec<Member>,
    pub my_role: Option<crate::Role>,
}

#[derive(Debug)]
// Messages dominate the size; events are moved through channels, not stored.
#[allow(clippy::large_enum_variant)]
pub enum ServiceEvent {
    Ready {
        me: crate::EndpointId,
        spaces: Vec<SpaceSnapshot>,
    },
    SpaceAdded(SpaceSnapshot),
    SearchResults {
        query: String,
        results: Vec<(SpaceId, ChatMessage)>,
    },
    /// History loaded for a jump; scroll to `id`.
    JumpTo {
        space: SpaceId,
        room: String,
        id: ulid::Ulid,
    },
    /// The DM space we asked for is ready (new or existing): show it.
    DmReady {
        space: SpaceId,
    },
    History {
        space: SpaceId,
        room: String,
        messages: Vec<ChatMessage>,
    },
    Ticket {
        space: SpaceId,
        ticket: String,
    },
    Backup {
        text: String,
        spaces: usize,
    },
    FileReady {
        hash: [u8; 32],
        path: std::path::PathBuf,
        /// Decided from the bytes, not the sender's name.
        kind: crate::FileKind,
        reveal: bool,
    },
    FileFailed {
        hash: [u8; 32],
        error: String,
    },
    Core(CoreEvent),
    /// A command failed; the service keeps running.
    Error(String),
    /// The service could not start or crashed.
    Fatal(String),
}

#[derive(Clone)]
pub struct ServiceHandle {
    tx: mpsc::UnboundedSender<Command>,
}

impl ServiceHandle {
    pub fn send(&self, cmd: Command) {
        // Fails only if the service thread is gone, which is reported via Fatal.
        let _ = self.tx.send(cmd);
    }
}

pub fn start(cfg: NodeConfig) -> (ServiceHandle, mpsc::UnboundedReceiver<ServiceEvent>) {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("budz-core".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = ev_tx.send(ServiceEvent::Fatal(format!("tokio runtime: {e}")));
                    return;
                }
            };
            if let Err(e) = rt.block_on(run(cfg, cmd_rx, ev_tx.clone())) {
                let _ = ev_tx.send(ServiceEvent::Fatal(format!("{e:#}")));
            }
        })
        .expect("spawn budz-core thread");
    (ServiceHandle { tx: cmd_tx }, ev_rx)
}

async fn run(
    cfg: NodeConfig,
    mut commands: mpsc::UnboundedReceiver<Command>,
    out: mpsc::UnboundedSender<ServiceEvent>,
) -> anyhow::Result<()> {
    let (node, mut core_events) = Node::spawn(cfg).await?;
    node.resume().await?;
    let spaces = node
        .spaces()?
        .into_iter()
        .map(|info| snapshot(&node, info))
        .collect::<anyhow::Result<_>>()?;
    let _ = out.send(ServiceEvent::Ready {
        me: node.id(),
        spaces,
    });

    loop {
        tokio::select! {
            cmd = commands.recv() => {
                let Some(cmd) = cmd else { break }; // UI closed
                if let Err(e) = handle(&node, cmd, &out).await {
                    let _ = out.send(ServiceEvent::Error(format!("{e:#}")));
                }
            }
            Some(ev) = core_events.recv() => {
                // Someone opened a DM with us: join it right away.
                if let CoreEvent::DmInvite { from, ticket } = &ev {
                    match node.accept_dm(*from, ticket).await {
                        Ok(Some(id)) => {
                            let _ = emit_space(&node, id, &out);
                        }
                        Ok(None) => {}
                        Err(e) => {
                            let _ = out.send(ServiceEvent::Error(format!("Couldn't open DM: {e:#}")));
                        }
                    }
                    continue;
                }
                let _ = out.send(ServiceEvent::Core(ev));
            }
        }
    }
    node.shutdown().await
}

fn snapshot(node: &Node, info: SpaceInfo) -> anyhow::Result<SpaceSnapshot> {
    Ok(SpaceSnapshot {
        rooms: node.rooms(info.id)?,
        members: node.members(info.id)?,
        my_role: node.my_role(info.id),
        info,
    })
}

fn space(node: &Node, id: SpaceId) -> anyhow::Result<crate::Space> {
    node.space(id)
        .ok_or_else(|| anyhow::anyhow!("unknown space {id}"))
}

async fn handle(
    node: &Node,
    cmd: Command,
    out: &mpsc::UnboundedSender<ServiceEvent>,
) -> anyhow::Result<()> {
    match cmd {
        Command::CreateSpace { name } => {
            let space = node.create_space(&name).await?;
            emit_space(node, space.id(), out)?;
        }
        Command::JoinSpace { ticket } => {
            let ticket: SpaceTicket = ticket.parse()?;
            let space = node.join_space(&ticket).await?;
            emit_space(node, space.id(), out)?;
        }
        Command::CreateRoom {
            space: id,
            name,
            kind,
        } => {
            space(node, id)?.create_room(&name, kind).await?;
        }
        Command::SendChat {
            space: id,
            room,
            text,
        } => {
            space(node, id)?.send_chat(&room, &text).await?;
        }
        Command::LoadHistory { space, room } => {
            let messages = node.history(space, &room, HISTORY_LIMIT)?;
            let _ = out.send(ServiceEvent::History {
                space,
                room,
                messages,
            });
        }
        Command::Ticket { space: id } => {
            let ticket = space(node, id)?.invite_ticket().await?.to_string();
            let _ = out.send(ServiceEvent::Ticket { space: id, ticket });
        }
        Command::RenewTicket { space: id } => {
            let ticket = space(node, id)?.renew_invite().await?.to_string();
            let _ = out.send(ServiceEvent::Ticket { space: id, ticket });
        }
        Command::RemoveMember { space: id, member } => {
            space(node, id)?.remove_member(member).await?;
        }
        Command::Reply {
            space: id,
            room,
            text,
            reply_to,
        } => {
            space(node, id)?.reply(&room, &text, reply_to).await?;
        }
        Command::React {
            space: id,
            id: msg,
            emoji,
            on,
        } => {
            space(node, id)?.react(msg, &emoji, on).await?;
        }
        Command::EditMessage {
            space: id,
            id: msg,
            text,
        } => {
            space(node, id)?.edit_message(msg, &text).await?;
        }
        Command::DeleteMessage { space: id, id: msg } => {
            space(node, id)?.delete_message(msg).await?;
        }
        Command::Search { space, query } => {
            let results = node.search(space, &query, 50)?;
            let _ = out.send(ServiceEvent::SearchResults { query, results });
        }
        Command::Jump { space, room, id } => {
            let messages = node
                .history_around(space, &room, id, 20)?
                .into_iter()
                .collect();
            let _ = out.send(ServiceEvent::History {
                space,
                room: room.clone(),
                messages,
            });
            let _ = out.send(ServiceEvent::JumpTo { space, room, id });
        }
        Command::StartDm { via, peer } => {
            let known = node.spaces()?.iter().any(|s| s.dm == Some(peer));
            let space = node.start_dm(via, peer).await?;
            if !known {
                emit_space(node, space, out)?;
            }
            let _ = out.send(ServiceEvent::DmReady { space });
        }
        Command::SetActivity(game) => node.set_activity(game).await,
        Command::StartScreen { space, room } => node.start_screen(space, &room).await?,
        Command::StopScreen => node.stop_screen().await,
        Command::ScreenFrame(jpeg) => node.screen_frame(jpeg),
        Command::WatchScreen { space, peer } => node.watch_screen(space, peer),
        Command::StopWatching => node.stop_watching(),
        Command::SetProfile { name, hue } => node.set_profile(&name, hue).await?,
        Command::ShareRelays { space: id, relays } => {
            space(node, id)?.share_relays(&relays).await?;
        }
        Command::Typing { space: id, room } => {
            space(node, id)?.typing(&room).await?;
        }
        Command::SetIdle(idle) => node.set_idle(idle).await,
        Command::JoinVoice { space, room } => {
            if let Err(e) = node.join_voice(space, &room).await {
                let _ = out.send(ServiceEvent::Core(CoreEvent::VoiceError {
                    message: format!("{e:#}"),
                }));
            }
        }
        Command::LeaveVoice => node.leave_voice().await,
        Command::VoiceFlags { muted, deafened } => node.set_voice_flags(muted, deafened).await,
        Command::Ptt(down) => node.set_ptt(down),
        Command::InputMode(mode) => node.set_input_mode(mode),
        Command::AudioProcessing {
            echo_cancellation,
            noise_suppression,
        } => node.set_audio_processing(echo_cancellation, noise_suppression),
        Command::PeerMix { peer, gain, muted } => node.set_peer_mix(peer, gain, muted),
        Command::SendFile {
            space: id,
            room,
            path,
            caption,
        } => {
            space(node, id)?.send_file(&room, &path, &caption).await?;
        }
        Command::OpenFile {
            space,
            file,
            author,
            reveal,
        } => {
            let hash = file.hash;
            let _ = out.send(match node.open_file(space, &file, author).await {
                Ok((path, kind)) => ServiceEvent::FileReady {
                    hash,
                    path,
                    kind,
                    reveal,
                },
                Err(e) => ServiceEvent::FileFailed {
                    hash,
                    error: format!("{e:#}"),
                },
            });
        }
        Command::AddRelay(url) => node.add_relay(&url).await,
        Command::RemoveRelay(url) => node.remove_relay(&url).await?,
        Command::Backup => {
            let backup = node.backup()?;
            let spaces = backup.spaces.len();
            let _ = out.send(ServiceEvent::Backup {
                text: backup.to_text(),
                spaces,
            });
        }
    }
    Ok(())
}

fn emit_space(
    node: &Node,
    id: SpaceId,
    out: &mpsc::UnboundedSender<ServiceEvent>,
) -> anyhow::Result<()> {
    let info = node
        .spaces()?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| anyhow::anyhow!("space {id} not stored"))?;
    let _ = out.send(ServiceEvent::SpaceAdded(snapshot(node, info)?));
    Ok(())
}
