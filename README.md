# budz

Private P2P voice + text chat for a small group of friends. Rust, iroh, GPUI. Rewrite of gamebudz.

- [Architecture](docs/ARCHITECTURE.md)
- [Security model](docs/SECURITY.md)

## Try M0 (terminal chat)

```sh
cargo run -p budz-relay                                                   # local relay on :3340
cargo run -p budz-core --example chat -- -n alice -r http://localhost:3340 create
cargo run -p budz-core --example chat -- -n bob join <ticket printed by alice>
```
