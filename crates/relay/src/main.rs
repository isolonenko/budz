//! budz relay: forwards encrypted iroh traffic when peers can't connect directly.
//!
//! M0: plain HTTP dev mode only (`http://<host>:3340`).
//! M5 adds TLS via ACME on :443, member allowlisting and the always-on member.

use std::net::{Ipv6Addr, SocketAddr};

use clap::Parser;
use iroh_relay::server::{RelayConfig, Server, ServerConfig};

#[derive(Parser)]
struct Args {
    /// HTTP bind address.
    #[arg(long, default_value_t = SocketAddr::from((Ipv6Addr::UNSPECIFIED, 3340)))]
    http_bind: SocketAddr,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let args = Args::parse();

    let mut config = ServerConfig::default();
    config.relay = Some(RelayConfig::new(args.http_bind));
    let mut server = Server::spawn(config).await?;
    tracing::info!(
        "relay listening on http://{}",
        server.http_addr().expect("relay enabled")
    );

    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = server.join() => {}
    }
    server.shutdown().await?;
    Ok(())
}
