//! M0 smoke test: terminal chat between budz peers.
//!
//!   cargo run -p budz-relay                                   # terminal 1: local relay on :3340
//!   cargo run -p budz-core --example chat -- -n alice -r http://localhost:3340 create
//!   cargo run -p budz-core --example chat -- -n bob join <ticket>

use std::path::PathBuf;

use budz_core::{CoreEvent, Identity, Node, NodeConfig, RelayUrl, SpaceTicket};
use clap::Parser;

#[derive(Parser)]
struct Args {
    /// Display name.
    #[arg(short, long)]
    name: String,
    /// Relay URL (repeatable). When joining, the ticket's relays are added.
    #[arg(short, long)]
    relay: Vec<RelayUrl>,
    /// Key file; defaults to a fresh throwaway identity.
    #[arg(long)]
    key: Option<PathBuf>,
    #[arg(long, default_value_t = 0)]
    port: u16,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Subcommand)]
enum Cmd {
    /// Create a new space and print its ticket.
    Create,
    /// Join a space from a ticket.
    Join { ticket: SpaceTicket },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let args = Args::parse();

    let identity = match &args.key {
        Some(path) => Identity::load_or_create(path)?,
        None => Identity::generate(),
    };
    let mut relays = args.relay.clone();
    if let Cmd::Join { ticket } = &args.cmd {
        for r in &ticket.relays {
            if !relays.contains(r) {
                relays.push(r.clone());
            }
        }
    }

    let node = Node::spawn(NodeConfig {
        identity,
        name: args.name.clone(),
        relays,
        bind_port: args.port,
    })
    .await?;
    println!("> you are {} ({})", args.name, node.id().fmt_short());

    let (space, mut events) = match &args.cmd {
        Cmd::Create => node.create_space().await?,
        Cmd::Join { ticket } => node.join_space(ticket).await?,
    };
    println!("> invite: {}", space.ticket());
    println!("> type and press enter to chat");

    let printer = tokio::spawn(async move {
        while let Some(ev) = events.recv().await {
            match ev {
                CoreEvent::PeerUp(p) => println!("> {} connected", p.fmt_short()),
                CoreEvent::PeerDown(p) => println!("> {} disconnected", p.fmt_short()),
                CoreEvent::PeerNamed { peer, name } => {
                    println!("> {} is {name}", peer.fmt_short())
                }
                CoreEvent::Chat {
                    from, name, text, ..
                } => {
                    let who = name.unwrap_or_else(|| from.fmt_short().to_string());
                    println!("{who}: {text}");
                }
                CoreEvent::Lagged => println!("> (missed some messages)"),
                CoreEvent::Rejected { reason } => println!("> rejected message: {reason}"),
            }
        }
    });

    let (line_tx, mut line_rx) = tokio::sync::mpsc::channel::<String>(16);
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            if line_tx.blocking_send(line).is_err() {
                break;
            }
        }
    });

    loop {
        tokio::select! {
            line = line_rx.recv() => {
                let Some(line) = line else { break };
                let text = line.trim();
                if !text.is_empty() {
                    space.send_chat("general", text).await?;
                }
            }
            _ = tokio::signal::ctrl_c() => break,
        }
    }

    printer.abort();
    node.shutdown().await
}
