//! Always-on GameBudz member.
//!
//! A normal member of your spaces that never logs off: it keeps the full
//! encrypted history, answers catch-up sync and invite redemption while
//! everyone else is offline, and keeps an encrypted copy of every attachment.
//! It can read the space like any member, so run it on a machine you trust.
//!
//!   budz-member --dir /var/lib/budz-member join gbz1…   # once, with an invite
//!   budz-member --dir /var/lib/budz-member              # then keep it running (systemd)

use std::path::PathBuf;

use anyhow::Context;
use budz_core::{CoreEvent, Identity, Node, NodeConfig, Profile, SpaceTicket};
use clap::Parser;

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// Where the identity, history and files live.
    #[arg(long, env = "BUDZ_DIR", default_value = "/var/lib/budz-member")]
    dir: PathBuf,
    /// Name shown to members (saved).
    #[arg(long)]
    name: Option<String>,
    /// UDP port for direct connections (0 = random). Open it in the firewall
    /// so friends can reach this member without a relay.
    #[arg(long, default_value_t = 0)]
    port: u16,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(clap::Subcommand)]
enum Cmd {
    /// Join a space with an invite ticket, sync, and exit.
    Join { ticket: String },
    /// Print this member's id and spaces, and exit.
    Status,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "budz_member=info,budz_core=warn".into()),
        )
        .init();
    let args = Args::parse();

    std::fs::create_dir_all(&args.dir).with_context(|| format!("create {}", args.dir.display()))?;
    let profile = Profile {
        dir: args.dir.clone(),
    };
    if let Some(name) = &args.name {
        profile.set_name(name)?;
    }
    let name = profile.name().unwrap_or_else(|| "Budz".into());
    // A plain key file (0600): servers have no keychain.
    let identity = Identity::load_or_create(&args.dir.join("identity.key"))?;

    let (node, mut events) = Node::spawn(NodeConfig {
        hue: profile.hue(&identity),
        identity,
        name: name.clone(),
        relays: profile.relays(),
        bind_port: args.port,
        data_dir: Some(args.dir.clone()),
    })
    .await?;
    tracing::info!("{name} ({}) starting", node.id().fmt_short());

    match args.cmd {
        Some(Cmd::Join { ticket }) => {
            let ticket: SpaceTicket = ticket.trim().parse().context("invalid invite ticket")?;
            let space = node.join_space(&ticket).await?;
            // Give history a moment to start syncing; the service finishes the rest.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(15), async {
                while let Some(ev) = events.recv().await {
                    if matches!(ev, CoreEvent::MembersChanged { .. }) {
                        break;
                    }
                }
            })
            .await;
            let name = node
                .spaces()?
                .into_iter()
                .find(|s| s.id == space.id())
                .map(|s| s.name)
                .unwrap_or_default();
            println!("joined \"{name}\" as {}", node.id().fmt_short());
            node.shutdown().await?;
            return Ok(());
        }
        Some(Cmd::Status) => {
            println!("id: {}", node.id());
            for s in node.spaces()? {
                println!("space: {} ({})", s.name, s.id);
            }
            node.shutdown().await?;
            return Ok(());
        }
        None => {}
    }
    let spaces = node.resume().await?;
    if spaces.is_empty() {
        anyhow::bail!("not in any space yet: run `budz-member join <ticket>` with an invite");
    }
    tracing::info!("online in {} space(s)", spaces.len());
    node.keep_files();

    loop {
        tokio::select! {
            ev = events.recv() => match ev {
                Some(CoreEvent::MembersChanged { space, members }) => {
                    tracing::info!("space {space}: {} members", members.len());
                }
                Some(CoreEvent::SpaceRelays { relays, .. }) => {
                    tracing::info!("space moved to relays {relays:?}");
                }
                Some(_) => {}
                None => break,
            },
            _ = shutdown() => break,
        }
    }
    tracing::info!("shutting down");
    node.shutdown().await?;
    Ok(())
}

async fn shutdown() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("signal handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
