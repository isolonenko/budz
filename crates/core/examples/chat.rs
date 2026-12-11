//! Terminal client over the same service API the GPUI app uses.
//!
//!   cargo run -p budz-relay                                     # local relay on :3340
//!   BUDZ_DIR=/tmp/alice cargo run -p budz-core --example chat -- -n alice -r http://localhost:3340 create friends
//!   BUDZ_DIR=/tmp/bob   cargo run -p budz-core --example chat -- -n bob join <ticket>
//!   BUDZ_DIR=/tmp/bob   cargo run -p budz-core --example chat -- -n bob      # resume stored spaces
//!
//! Lines typed go to the first space's `general` room.

use budz_core::{
    CoreEvent, NodeConfig, Profile, RelayUrl, RoomKind, SpaceId,
    service::{self, Command, ServiceEvent},
};
use clap::Parser;

#[derive(Parser)]
struct Args {
    /// Display name (saved to the profile).
    #[arg(short, long)]
    name: Option<String>,
    /// Extra relay URL (repeatable).
    #[arg(short, long)]
    relay: Vec<RelayUrl>,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(clap::Subcommand)]
enum Cmd {
    /// Create a new space.
    Create { name: String },
    /// Join a space from a ticket.
    Join { ticket: String },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let args = Args::parse();
    let profile = Profile::from_env()?;
    if let Some(name) = &args.name {
        profile.set_name(name)?;
    }
    let name = profile.name().unwrap_or_else(|| "anon".into());
    let mut relays = profile.relays();
    relays.extend(args.relay);

    let identity = profile.identity()?;
    let (svc, mut events) = service::start(NodeConfig {
        hue: profile.hue(&identity),
        identity,
        name: name.clone(),
        relays,
        bind_port: 0,
        data_dir: Some(profile.dir.clone()),
    });

    let (line_tx, mut line_rx) = tokio::sync::mpsc::channel::<String>(16);
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            if line_tx.blocking_send(line).is_err() {
                break;
            }
        }
    });

    let mut current: Option<(SpaceId, String)> = None;
    // Newest message seen, for /reply and /react.
    let mut last_msg: Option<budz_core::Ulid> = None;
    let mut voice_room: Option<String> = None;
    let mut cmd = args.cmd;
    loop {
        tokio::select! {
            ev = events.recv() => {
                let Some(ev) = ev else { break };
                match ev {
                    ServiceEvent::Ready { me, spaces } => {
                        println!("> you are {name} ({})", me.fmt_short());
                        for s in &spaces {
                            println!("> stored space: {} ({} rooms)", s.info.name, s.rooms.len());
                        }
                        if let Some(first) = spaces.first() {
                            voice_room = first.rooms.iter().find(|r| r.kind == RoomKind::Voice).map(|r| r.id.clone());
                            select_general(&svc, &mut current, first.info.id, &first.rooms);
                        }
                        if let Ok(db) = std::env::var("BUDZ_VA_DB") {
                            svc.send(Command::InputMode(budz_core::InputMode::VoiceActivity { threshold_db: db.parse().unwrap_or(-40.0) }));
                        }
                        match cmd.take() {
                            Some(Cmd::Create { name }) => svc.send(Command::CreateSpace { name }),
                            Some(Cmd::Join { ticket }) => svc.send(Command::JoinSpace { ticket }),
                            None => {}
                        }
                    }
                    ServiceEvent::SpaceAdded(s) => {
                        println!("> joined space '{}'", s.info.name);
                        select_general(&svc, &mut current, s.info.id, &s.rooms);
                        svc.send(Command::Ticket { space: s.info.id });
                    }
                    ServiceEvent::Ticket { ticket, .. } => println!("> invite: {ticket}"),
                    ServiceEvent::Backup { spaces, .. } => println!("> backup created ({spaces} spaces)"),
                    ServiceEvent::DmReady { .. } => println!("> DM ready"),
                    ServiceEvent::SearchResults { results, .. } => {
                        for (_, m) in results {
                            println!("[found] {}", m.text);
                        }
                    }
                    ServiceEvent::JumpTo { .. } => {}
                    ServiceEvent::FileReady { path, .. } => println!("> file ready: {}", path.display()),
                    ServiceEvent::FileFailed { error, .. } => println!("> file failed: {error}"),
                    ServiceEvent::History { messages, .. } => {
                        for m in messages {
                            let who = m.author_name.unwrap_or_else(|| m.author.fmt_short().to_string());
                            println!("[history] {who}: {}", m.text);
                        }
                    }
                    ServiceEvent::Core(ev) => {
                        if let CoreEvent::Message { message, .. } = &ev {
                            last_msg = Some(message.id);
                        }
                        if let CoreEvent::RoomCreated { room, .. } = &ev
                            && room.kind == RoomKind::Voice
                        {
                            voice_room.get_or_insert(room.id.clone());
                        }
                        print_core(ev, &mut current, &svc)
                    }
                    ServiceEvent::Error(e) => println!("> error: {e}"),
                    ServiceEvent::Fatal(e) => {
                        println!("> fatal: {e}");
                        break;
                    }
                }
            }
            line = line_rx.recv() => {
                let Some(line) = line else { break };
                let text = line.trim();
                match &current {
                    Some((space, room)) if text == "/typing" => svc.send(Command::Typing { space: *space, room: room.clone() }),
                    Some(_) if text == "/idle" => svc.send(Command::SetIdle(true)),
                    Some((space, _)) if text == "/voice" => {
                        if let Some(room) = &voice_room {
                            svc.send(Command::JoinVoice { space: *space, room: room.clone() });
                        }
                    }
                    Some(_) if text == "/leave" => svc.send(Command::LeaveVoice),
                    Some((space, _)) if text.starts_with("/screen ") && voice_room.is_some() => {
                        // Test helper: "share" a JPEG file as the screen, 5 frames/s.
                        let jpeg = std::fs::read(text["/screen ".len()..].trim())?;
                        svc.send(Command::StartScreen {
                            space: *space,
                            room: voice_room.clone().unwrap(),
                        });
                        let svc = svc.clone();
                        std::thread::spawn(move || loop {
                            svc.send(Command::ScreenFrame(jpeg.clone()));
                            std::thread::sleep(std::time::Duration::from_millis(200));
                        });
                    }
                    Some((space, room)) if text.starts_with("/reply ") && last_msg.is_some() => {
                        svc.send(Command::Reply {
                            space: *space,
                            room: room.clone(),
                            text: text["/reply ".len()..].into(),
                            reply_to: last_msg.unwrap(),
                        })
                    }
                    Some((space, _)) if text.starts_with("/react ") && last_msg.is_some() => {
                        svc.send(Command::React {
                            space: *space,
                            id: last_msg.unwrap(),
                            emoji: text["/react ".len()..].trim().into(),
                            on: true,
                        })
                    }
                    Some((space, room)) if text.starts_with("/file ") => svc.send(Command::SendFile {
                        space: *space,
                        room: room.clone(),
                        path: text["/file ".len()..].trim().into(),
                        caption: String::new(),
                    }),
                    Some((space, room)) if !text.is_empty() => svc.send(Command::SendChat {
                        space: *space,
                        room: room.clone(),
                        text: text.to_owned(),
                    }),
                    None => println!("> no space yet"),
                    _ => {}
                }
            }
            _ = tokio::signal::ctrl_c() => break,
        }
    }
    Ok(())
}

fn select_general(
    svc: &service::ServiceHandle,
    current: &mut Option<(SpaceId, String)>,
    space: SpaceId,
    rooms: &[budz_core::Room],
) {
    if current.is_some() {
        return;
    }
    if let Some(room) = rooms.iter().find(|r| r.kind == RoomKind::Text) {
        *current = Some((space, room.id.clone()));
        svc.send(Command::LoadHistory {
            space,
            room: room.id.clone(),
        });
    }
}

fn print_core(
    ev: CoreEvent,
    current: &mut Option<(SpaceId, String)>,
    svc: &service::ServiceHandle,
) {
    match ev {
        CoreEvent::PeerUp { peer, .. } => println!("> {} connected", peer.fmt_short()),
        CoreEvent::PeerDown { peer, .. } => println!("> {} disconnected", peer.fmt_short()),
        CoreEvent::PeerNamed { peer, name, .. } => println!("> {} is {name}", peer.fmt_short()),
        CoreEvent::Message { message: m, .. } => {
            let who = m
                .author_name
                .unwrap_or_else(|| m.author.fmt_short().to_string());
            println!("{who}: {}", m.text);
        }
        CoreEvent::RoomCreated { space, room } => {
            println!("> room #{} ({:?})", room.name, room.kind);
            select_general(svc, current, space, std::slice::from_ref(&room));
        }
        CoreEvent::SpaceRenamed { name, .. } => println!("> space is now '{name}'"),
        CoreEvent::SpaceRelays { relays, .. } => println!("> space relays: {relays:?}"),
        CoreEvent::MessageEdited { text, .. } => println!("> (edited) {text}"),
        CoreEvent::MessageDeleted { .. } => println!("> a message was deleted"),
        CoreEvent::ScreenShare { peer, on, .. } => {
            println!(
                "> {} {} sharing their screen",
                peer.fmt_short(),
                if on { "started" } else { "stopped" }
            )
        }
        CoreEvent::ScreenFrame { .. } => {}
        CoreEvent::Activity { peer, game, .. } => match game {
            Some(g) => println!("> {} is playing {g}", peer.fmt_short()),
            None => println!("> {} stopped playing", peer.fmt_short()),
        },
        CoreEvent::DmInvite { from, .. } => println!("> {} opened a DM", from.fmt_short()),
        CoreEvent::ScreenEnded { .. } => println!("> screen share ended"),
        CoreEvent::ReactionsChanged { reactions, .. } => {
            let r: Vec<String> = reactions
                .iter()
                .map(|r| format!("{} {}", r.emoji, r.by.len()))
                .collect();
            println!("> reactions: {}", r.join("  "));
        }
        CoreEvent::MembersChanged { members, .. } => {
            println!(
                "> members: {}",
                members
                    .iter()
                    .map(|m| m.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        CoreEvent::Presence { peer, status, .. } => {
            println!("> {} is {status:?}", peer.fmt_short())
        }
        CoreEvent::Typing { .. } => {}
        CoreEvent::Voice { peer, state, .. } => println!("> {} voice: {state:?}", peer.fmt_short()),
        CoreEvent::VoiceLevels {
            transmitting,
            receiving,
            input_db,
            ..
        } => {
            if transmitting || !receiving.is_empty() {
                println!(
                    "> voice: mic {input_db:.0} dB, sending {transmitting}, receiving from {:?}",
                    receiving
                        .iter()
                        .map(|p| p.fmt_short().to_string())
                        .collect::<Vec<_>>()
                );
            }
        }
        CoreEvent::VoiceError { message } => println!("> voice error: {message}"),
        CoreEvent::Links { links } => {
            for l in links {
                println!(
                    "> link {}: {} {} ms",
                    l.peer.fmt_short(),
                    if l.direct { "direct" } else { "relay" },
                    l.rtt_ms
                );
            }
        }
        CoreEvent::Lagged { .. } => println!("> (missed some messages; will resync)"),
        CoreEvent::Rejected { reason, .. } => println!("> rejected: {reason}"),
    }
}
