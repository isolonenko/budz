# Architecture

Private voice + text chat for a small group of friends. Desktop only. No accounts, no central server that can read or block it.

## Principles

- **Peer-to-peer first.** Peers connect directly over iroh (QUIC + NAT hole punching). Relays are fallback transport only and see ciphertext.
- **Only our relays.** n0's public relays and discovery are never used. Tickets carry the relay list.
- **UI-agnostic core.** All networking and state lives in `budz-core`. The GPUI app is a thin shell.
- **One static binary to self-host.** `budz-relay` + `install.sh`, no Docker.

## Crates

| Crate | Role | Status |
|---|---|---|
| `proto` | Wire types (`Payload`, `Signed`), postcard encoding, `WIRE_VERSION` | M0 |
| `core` | Identity, node, spaces, gossip, tickets, membership, crypto, storage, sync | M1.5 |
| `relay` | iroh-relay server; later TLS/ACME, member allowlist, always-on member, SFU | M0 (dev HTTP only) |
| `voice` | cpal → sonora (WebRTC AEC3/NS/AGC2, pure Rust) → VAD gate → opus-pure → packets; jitter buffer → decode/PLC → mix | M3 |
| `app` | GPUI desktop client (own widgets; gpui-component targets the `gpui-pre` fork) | M1 |

## Data model

| Concept | Primitive | Notes |
|---|---|---|
| User | ed25519 keypair = iroh `EndpointId` | Name/avatar announced in the space |
| Space | gossip topic + local SQLite | See "Storage and sync" below |
| Invite | `SpaceTicket` (`gbz1…`) | topic + entry peers + relays + invite secret |
| Room | `rooms/{id}` entry | `text` \| `voice` |
| Message | `msg/{room}/{ulid}` entry | unique keys, no LWW conflicts |
| Attachment | `FileRef` in a sealed message; blob fetched over `budz/blob/1` | random key per file, blake3 of the ciphertext, ≤25 MB |
| Presence / typing / voice roster | sealed gossip payloads | ephemeral, never stored; presence every 20 s, offline after 65 s or on quit |

### Storage and sync (M1)

SQLite (`rusqlite`, bundled) per device. Every persistent thing is a signed `Event` with a ULID; the store keeps the raw signed bytes, so history can be forwarded and still verified.

- **Live:** events are broadcast on the space's gossip topic.
- **Catch-up:** when a gossip neighbor comes up, each side pulls from the other over ALPN `budz/sync/1`: "here are the ids I have, send what I'm missing". Sending all ids is fine at friend scale (10k messages ≈ 160 KB); switch to range-based reconciliation if it ever matters.
- **Rejoin after restart:** dial the most recently seen peers of each space through our relays.

iroh-docs was rejected for now: its latest release pins older iroh-gossip/blobs than the rest of the stack.

## Voice

- **Audio stack, all pure Rust:** cpal for devices (device-default buffer sizes; Bluetooth headsets reject fixed large buffers), sonora (port of WebRTC audio processing: AEC3, noise suppression, AGC2), opus-pure (32 kbps VoIP, in-band FEC). 10 ms processing blocks at 48 kHz mono, 20 ms Opus frames.
- **Gate:** voice activity (threshold in dBFS, 300 ms hangover) or push-to-talk. PTT works while the window is focused; a global hotkey would steal the key from other apps, so background PTT is *planned* (needs a modifier combo or mouse button).
- **Transport:** members in the same voice room open a `budz/voice/1` connection (lower key dials). Opus packets travel as QUIC datagrams on that PQ-encrypted connection: `seq u32 | flags u8 | opus`. Voice connections are member-gated.
- **Roster:** each member's voice room, mute and deafen travel in the encrypted presence, re-announced on change.
- **Receive:** per-peer jitter buffer (60 ms target), Opus loss concealment, mixed and fed to the echo canceller as the render reference.
- **Mesh** is fine up to ~6 people; SFU mode in `relay` (forwarding datagrams without decoding) is planned for M6.

## GPUI ↔ core boundary

GPUI has its own executor; iroh needs tokio. Core runs on a dedicated tokio thread.

```
GPUI main thread                         tokio thread (core)
 AppState entity  ◄── cx.spawn loop ◄──  CoreEvent channel
 views ─ action ──► Command channel ───► core
```

Views: `SpaceRail` | `RoomList` + voice roster | `ChatView` | `VoicePanel` | `Settings`.

## Blocking resistance

- Traffic is direct UDP/QUIC or HTTPS:443 to our relay.
- Tickets list 2+ relays. A blocked relay is replaced by running `install.sh` on a new VPS; the new list propagates through the space.
- Relay access restricted to member keys (iroh-relay `AccessControl`).

## Platforms

Developed on macOS. Every dependency supports Windows and Linux (X11/Wayland), but the titlebar assumes macOS traffic lights and nothing has been built there yet. *Planned:* CI builds for all three and per-OS window controls.

## Milestones

- [x] **M0** — two CLI peers chat through a self-hosted relay (`cargo run -p budz-core --example chat`)
- [x] **M1** — GPUI text chat: spaces, rooms, invites, persistent history, catch-up sync
- [x] **M1.5** — identity in keychain, signed membership, invites, E2E encryption, post-quantum key exchange and key wrapping (see SECURITY.md)
- [x] **M2** — presence (online/idle/offline heartbeats), typing, join/leave sounds, direct-vs-relay badge with RTT
- [x] **M3** — voice rooms with AEC/NS/AGC, voice activity or push-to-talk, mute/deafen, voice screen and Audio settings (mesh-ready)
- [x] **M4** — per-member volume (0–200%) and mute-for-me, from the right-click menu and tile hover, remembered per member; mesh voice
- [x] **M5** — hosted relay (relay.budz.win, TLS, default), encrypted attachments, `install.sh` (relay or always-on member), relay rotation (admins share a relay list to the space), always-on member (`budz-member`)
- [ ] **M6** — SFU mode, Telegram notification bot
- [x] **M7** — everyday features: rename yourself and avatar color, edit/delete, replies, emoji reactions, desktop notifications with @mentions/@everyone and per-room mute, global push-to-talk/mute/deafen shortcuts, screen sharing (JPEG frames over `budz/screen/1`), direct messages (private two-person spaces, invite encrypted to the friend's X-Wing key), local message search, interface size and resizable sidebars, now playing (opt-in per game), and an always-on-top voice overlay (a separate window, no game injection)

## Risks

- API churn in iroh and GPUI: versions are pinned exactly in `Cargo.toml`.
- Voice is ~half the total effort; text ships first.
