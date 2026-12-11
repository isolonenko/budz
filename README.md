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

## Terminal client

```sh
BUDZ_DIR=/tmp/alice cargo run -p budz-core --example chat -- -n alice -r http://localhost:3340 create friends
BUDZ_DIR=/tmp/bob   cargo run -p budz-core --example chat -- -n bob join <ticket>
```
