# budz

Private P2P voice + text chat for a small group of friends. Rust, iroh, GPUI. Rewrite of gamebudz.

- [Architecture](docs/ARCHITECTURE.md)
- [Security model](docs/SECURITY.md)

## Run the app

```sh
cargo run -p budz-relay              # local relay on :3340 (or deploy one)
BUDZ_RELAYS=http://localhost:3340 cargo run -p budz-app
```

Run a second instance with its own data: `BUDZ_DIR=/tmp/budz2 cargo run -p budz-app`.
Data lives in `~/Library/Application Support/dev.budz.budz` by default.

Shaders compile at runtime (`runtime_shaders`), so the Xcode Metal Toolchain isn't required.

## Linux

Linux builds (AppImage, .deb, Arch) need a 2024 or newer distro: Ubuntu 24.04+,
Debian 13, Fedora 40+, Arch/Omarchy. Screen sharing uses PipeWire.

## Run your own relay

On a Linux VPS (x86_64 or arm64, systemd) with a DNS name pointing at it and
ports 80/tcp, 443/tcp, 7842/udp open:

```sh
curl -fsSL https://budz.win/install.sh | sudo bash -s -- relay.example.com you@example.com
```

It installs the pinned, checksum-verified upstream `iroh-relay`, gets a Let's
Encrypt certificate and runs it under systemd. Then in GameBudz: Settings →
Relays → add `https://relay.example.com`, and **Share with a space** to move a
space you admin onto it. Every member switches right away, so a blocked relay
is replaced without new invites.

## Always-on member

A friend that never logs off: it keeps the encrypted history and attachments,
so catch-up and invites work while everyone else is offline. Create an invite
in the app, then on a server you trust (x86_64):

```sh
curl -fsSL https://budz.win/install.sh | sudo bash -s -- --member gbz1… "Budz"
```

It's a full member and can read the space, so treat the server like one of
your devices. Locally: `cargo run -p budz-member -- --dir /tmp/keeper join <ticket>`.

## Website

`site/` is budz.win, served as Cloudflare Worker static assets (`wrangler.jsonc`).
Deploy with `npx wrangler deploy` (after `npx wrangler login`).

## Terminal client

```sh
BUDZ_DIR=/tmp/alice cargo run -p budz-core --example chat -- -n alice -r http://localhost:3340 create friends
BUDZ_DIR=/tmp/bob   cargo run -p budz-core --example chat -- -n bob join <ticket>
```
